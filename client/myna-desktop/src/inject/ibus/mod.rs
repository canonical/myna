//! `IbusInjector` — the shipped `IBus` text-injection backend (plan T22, T018).
//!
//! Speaks the `IBus` wire protocol (D-Bus / `GVariant`) directly over `zbus`
//! (research R1): no FFI, no GObject-introspection, no subprocess. It registers
//! an `IBus` component + engine, is made the active (global) engine per session,
//! commits committed segments via the engine's `CommitText` signal, and restores
//! the prior engine on release. Focus arrives through the engine's
//! `FocusInId`/`FocusOutId` methods, which bind each utterance's lease to one
//! input context, and secure-field state through its write-only `ContentType`
//! property (R4/R5).
//!
//! Commit-only by default; with the controller's opt-in `--preedit` (R9), the
//! volatile streaming hypothesis is rendered via `UpdatePreeditText` (underlined,
//! replaced on each update, cleared by `commit`/`HidePreeditText`) — never
//! committed, and withheld from known-secure fields exactly like `commit`.
//!
//! ## Verification
//!
//! The connection layer (address discovery + `zbus` bus handshake) and the
//! `GVariant` serialization (`IBusText`/`IBusEngineDesc`/`IBusComponent` shapes)
//! are validated here; end-to-end injection into a focused field only exists
//! against a live `IBus` daemon with a focused input context, so it is proven by
//! the env-gated suite (`MYNA_IBUS_TESTS=1`, `tests/ibus_hw.rs`, T017) and the
//! manual spoken run (T021) — on the desktop VM and on hardware unchanged
//! Activating the engine must never be done casually: it becomes
//! the user's global input method until restored.

mod address;
mod engine;
mod lease;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use zbus::zvariant::{OwnedValue, Str, Value};
use zbus::{Address, Connection};

use super::{
    Activation, FocusEvent, InjectError, Injector, Support, Target, TextInputCapabilities,
};

use address::discover_address;
use engine::{EngineObject, EngineState, FactoryObject, activation_for};
use lease::{CONTENT_TYPE_GRACE, FOCUS_WAIT, Retired, Standing, Switched, commit_pieces, reclaims};
const IBUS_SERVICE: &str = "org.freedesktop.IBus";
const IBUS_PATH: &str = "/org/freedesktop/IBus";
const IBUS_IFACE: &str = "org.freedesktop.IBus";
const ENGINE_IFACE: &str = "org.freedesktop.IBus.Engine";

const COMPONENT_NAME: &str = "org.freedesktop.IBus.Myna";
const ENGINE_NAME: &str = "myna-stt";
const FACTORY_PATH: &str = "/org/freedesktop/IBus/Factory";
const ENGINE_PATH: &str = "/org/freedesktop/IBus/Engine/Myna";

/// `IBusPreeditFocusMode::CLEAR`: the preedit is discarded on focus-out (never
/// implicitly committed) — the only safe mode for volatile dictation text.
/// The daemon parses the engine's `UpdatePreeditText` signal strictly as
/// `(vubu)` (ibus 1.5.34, bus/engineproxy.c): a 3-arg `(vub)` emission fails
/// `g_variant_get` there and is dropped *silently* — the engine MUST send the
/// mode. (Root-caused 2026-07-28: commits landed but preedit never rendered.)
const PREEDIT_MODE_CLEAR: u32 = 0;

// ── GVariant builders (IBus serializable objects) ───────────────────────────
//
// IBus serializes objects as `(s a{sv} <fields...>)`: a type-name string, an
// attachments dict, then the class fields. Shapes verified against the running
// daemon's `GetGlobalEngine` reply and locally by signature.

fn empty_attach() -> HashMap<String, Value<'static>> {
    HashMap::new()
}

/// `IBusAttrList` → `(sa{sv}av)`.
fn ibus_attr_list(attrs: Vec<Value<'static>>) -> Value<'static> {
    Value::from(("IBusAttrList", empty_attach(), attrs))
}

/// `IBusText` → `(sa{sv}sv)`: the committed string with an empty attribute list.
fn ibus_text(text: &str) -> Value<'static> {
    ibus_preedit_text(text, false)
}

// IBusAttrType / IBusAttrPreedit constants for the preedit attribute.
//
// GNOME Shell requests semantic preedit hints and deliberately ignores visual
// attributes such as UNDERLINE. WHOLE lets each client render composing text
// appropriately; traditional IBus clients commonly map it to an underline.
const ATTR_TYPE_HINT: u32 = 4;
const ATTR_PREEDIT_WHOLE: u32 = 1;

/// `IBusText` for preedit: the volatile hypothesis marked as composing over its
/// whole length, leaving the client to choose the visual treatment. Without
/// `hint` the attribute list is empty, the path libibus handles safely.
fn ibus_preedit_text(text: &str, hint: bool) -> Value<'static> {
    let attrs = if hint {
        let end = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
        vec![Value::from((
            "IBusAttribute",
            empty_attach(),
            ATTR_TYPE_HINT,
            ATTR_PREEDIT_WHOLE,
            0u32,
            end,
        ))]
    } else {
        Vec::new()
    };
    // The 4th field is a `Value<'static>`, which `Value::from` wraps in a
    // variant (`v`) rather than inlining the structure: `IBusText`'s attribute
    // list must be `(sa{sv}sv)` for `UpdatePreeditText` (daemon compatibility).
    Value::from((
        "IBusText",
        empty_attach(),
        text.to_string(),
        ibus_attr_list(attrs),
    ))
}

/// Wire layout of `IBusEngineDesc` → `(sa{sv}ssssssssussssssss)`.
#[derive(zbus::zvariant::Value)]
struct IBusEngineDesc {
    type_name: Str<'static>,
    attachments: HashMap<String, Value<'static>>,
    name: Str<'static>,
    longname: Str<'static>,
    description: Str<'static>,
    language: Str<'static>,
    license: Str<'static>,
    author: Str<'static>,
    icon: Str<'static>,
    layout: Str<'static>,
    rank: u32,
    hotkeys: Str<'static>,
    symbol: Str<'static>,
    setup: Str<'static>,
    layout_variant: Str<'static>,
    layout_option: Str<'static>,
    version: Str<'static>,
    textdomain: Str<'static>,
    icon_prop_key: Str<'static>,
}

/// `IBusEngineDesc` → `(sa{sv}ssssssssussssssss)` (layout confirmed against the
/// daemon): name/longname/description/language/license/author/icon/layout, rank,
/// then 8 trailing strings.
fn ibus_engine_desc() -> Value<'static> {
    Value::from(IBusEngineDesc {
        type_name: Str::from_static("IBusEngineDesc"),
        attachments: empty_attach(),
        name: Str::from_static(ENGINE_NAME),
        longname: Str::from_static("myna dictation"),
        description: Str::from_static("myna speech-to-text"),
        language: Str::from_static("en"),
        license: Str::from_static("AGPL-3.0-or-later"),
        author: Str::from_static("myna"),
        icon: Str::from_static(""),
        layout: Str::from_static("default"),
        rank: 0,
        hotkeys: Str::from_static(""),
        symbol: Str::from_static(""),
        setup: Str::from_static(""),
        layout_variant: Str::from_static(""),
        layout_option: Str::from_static(""),
        version: Str::from_static(""),
        textdomain: Str::from_static(""),
        icon_prop_key: Str::from_static(""),
    })
}

/// `IBusComponent` → `(sa{sv}ssssssssavav)`: metadata, observed paths (none), and
/// our one engine description.
fn ibus_component() -> Value<'static> {
    Value::from((
        "IBusComponent",
        empty_attach(),
        COMPONENT_NAME,
        "myna dictation",
        "1.0",
        "AGPL-3.0-or-later",
        "myna",
        "",
        "",
        "",
        Vec::<Value<'static>>::new(),
        vec![ibus_engine_desc()],
    ))
}

/// The character before char offset `pos` of a serialized `IBusText`.
fn char_before(text: &Value<'_>, pos: u32) -> Option<char> {
    let Value::Structure(text) = text else {
        return None;
    };
    let Some(Value::Str(text)) = text.fields().get(2) else {
        return None;
    };
    let pos = usize::try_from(pos).ok()?.checked_sub(1)?;
    text.chars().nth(pos)
}

/// Map a failed `IBus` call to the [`InjectError`] arm that says the right thing
/// about the *connection*. A transport failure (the socket is closed: `IBus`
/// restarted under us, which every input-source change and GNOME Shell
/// replace does) is `Unavailable`, so `LazyInjector` drops this connection
/// and opens a fresh one. Anything the daemon answered - an unknown engine,
/// a refused component - says nothing about the socket and stays `Backend`.
#[expect(
    clippy::needless_pass_by_value,
    reason = "used as zbus::Error map_err adapter"
)]
fn classify(member: &str, e: zbus::Error) -> InjectError {
    if matches!(e, zbus::Error::InputOutput(_)) {
        InjectError::Unavailable(format!("{member} failed: {e} (IBus connection lost)"))
    } else {
        InjectError::Backend(format!("{member} failed: {e}"))
    }
}

async fn call(
    conn: &Connection,
    member: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
) -> Result<zbus::Message, InjectError> {
    conn.call_method(
        Some(IBUS_SERVICE),
        IBUS_PATH,
        Some(IBUS_IFACE),
        member,
        body,
    )
    .await
    .map_err(|e| classify(member, e))
}

/// The global engine's name, `None` where the daemon names none, which it
/// answers with an error. Only a lost connection is an error here.
async fn global_engine_of(conn: &Connection) -> Result<Option<String>, InjectError> {
    let msg = match call(conn, "GetGlobalEngine", &()).await {
        Ok(msg) => msg,
        Err(InjectError::Backend(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let Ok(Value::Structure(desc)) = msg.body().deserialize::<OwnedValue>().map(Value::from) else {
        return Ok(None);
    };
    Ok(match desc.fields().get(2) {
        Some(Value::Str(name)) => Some(name.to_string()),
        _ => None,
    })
}

/// `IBus` engine-over-`zbus` injector (the shipped backend).
pub struct IbusInjector {
    conn: Connection,
    state: Arc<EngineState>,
}

impl std::fmt::Debug for IbusInjector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IbusInjector").finish_non_exhaustive()
    }
}

impl IbusInjector {
    /// Connect to the `IBus` daemon's private bus. `Err(Unavailable)` if `IBus` is
    /// not reachable.
    pub async fn connect() -> Result<Self, InjectError> {
        Self::connect_to(discover_address()?).await
    }

    /// Connect to the `IBus` daemon at `address`, as `connect` does to the
    /// session's.
    pub async fn connect_to(address: Address) -> Result<Self, InjectError> {
        let state = Arc::new(EngineState::new());
        // Served by the builder, which returns only once the object server
        // listens: `ObjectServer::at` returns before, and a `CreateEngine`
        // arriving in between is dropped unanswered.
        let conn = zbus::conn::Builder::address(address)
            .map_err(|e| InjectError::Unavailable(format!("bad IBus address: {e}")))?
            .serve_at(FACTORY_PATH, FactoryObject)
            .and_then(|b| {
                b.serve_at(
                    ENGINE_PATH,
                    EngineObject {
                        state: Arc::clone(&state),
                    },
                )
            })
            .map_err(|e| InjectError::Backend(format!("serve engine: {e}")))?
            .build()
            .await
            .map_err(|e| InjectError::Unavailable(format!("cannot connect to IBus: {e}")))?;
        Ok(Self { conn, state })
    }

    /// The active global engine's name.
    pub async fn global_engine(&self) -> Option<String> {
        global_engine_of(&self.conn).await.ok().flatten()
    }
}

/// `IBus` has a replacement-safe preedit region (R9); whether it is used is the
/// controller's call. The daemon asks every field for its surrounding text
/// (`ActiveSurroundingText`) and delivers its content type (`ContentType`).
pub const CAPABILITIES: TextInputCapabilities = TextInputCapabilities {
    preedit: true,
    surrounding_text: true,
    secure_field_detection: Support::Supported,
};

impl IbusInjector {
    /// Make our engine global under a new lease, recording `displaced` as the
    /// engine to restore once that succeeds, and wait for the daemon to focus
    /// it. Whether the focus came is the second value.
    async fn switch(&self, displaced: Option<String>) -> Result<(u64, bool), InjectError> {
        // Before the switch, which focuses the engine before it returns.
        let lease = self.state.mint();
        if let Err(err) = call(&self.conn, "SetGlobalEngine", &(ENGINE_NAME,)).await {
            self.state.retire(lease);
            return Err(err);
        }
        self.state.displace(displaced);
        // The daemon writes ContentType after FocusIn to a newly activated
        // engine, so wait for focus and give the write a grace to land.
        let focus_received = self.state.focus_arrived(lease).await;
        if focus_received {
            tokio::time::sleep(CONTENT_TYPE_GRACE).await;
        }
        Ok((lease, focus_received))
    }

    async fn rollback(&self, lease: u64) {
        let retired = self.state.retire(lease);
        if let Some(displaced) = self.state.reclaim(retired) {
            drop(call(&self.conn, "SetGlobalEngine", &(displaced,)).await);
        }
    }
}

/// The global engine once it is no longer `before`, or after `FOCUS_WAIT`.
/// The daemon cancels a switch as soon as a newer one arrives, and names the
/// newer engine only once its switch finishes.
async fn switched_since<F, Fut>(before: Option<&str>, mut read: F) -> Option<String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<String>>,
{
    let deadline = tokio::time::Instant::now() + FOCUS_WAIT;
    loop {
        let now = read().await;
        if now.as_deref() != before || tokio::time::Instant::now() >= deadline {
            return now;
        }
        tokio::time::sleep(SWITCH_POLL).await;
    }
}

/// How often a failed switch asks whether another engine is landing.
const SWITCH_POLL: Duration = Duration::from_millis(10);

/// How many times an acquire makes our engine global: the first switch and
/// one claim back.
const SWITCHES: u32 = 2;

/// How an acquire's switch to our engine went.

#[async_trait]
impl Injector for IbusInjector {
    /// Acquiring switches the global engine to ours. The rollback on error
    /// can only restore an input method the connection was able to read.
    async fn acquire(&mut self) -> Result<Box<dyn Target>, InjectError> {
        // Read before the switch; recorded once it has succeeded.
        let before = self.global_engine().await;

        call(&self.conn, "RegisterComponent", &(ibus_component(),)).await?;
        let mut displaced = before.clone();
        let mut switch = 1;
        let (lease, focus_received) = loop {
            // The switch answering is no proof it stuck: an engine made global
            // just after it, by the Shell or the user, wins without failing it.
            let (taker, error) = match self.switch(displaced.clone()).await {
                Ok((lease, focus_received)) => match global_engine_of(&self.conn).await {
                    Ok(Some(name)) if name == ENGINE_NAME => break (lease, focus_received),
                    Ok(now) => {
                        self.state.taken(lease);
                        if !reclaims(switch, Switched::Answered, now.as_deref()) {
                            myna_core::dbg_log!(
                                "inject",
                                "acquire refused: the global engine is {now:?}"
                            );
                            self.state.retire(lease);
                            return Err(InjectError::FocusLost);
                        }
                        (now, None)
                    }
                    Err(err) => {
                        self.rollback(lease).await;
                        return Err(err);
                    }
                },
                Err(err) => {
                    let now = switched_since(before.as_deref(), || self.global_engine()).await;
                    let failed = Switched::Failed {
                        before: before.as_deref(),
                    };
                    if !reclaims(switch, failed, now.as_deref()) {
                        return Err(err);
                    }
                    (now, Some(err))
                }
            };
            myna_core::dbg_log!(
                "inject",
                "acquire: {taker:?} took the global engine ({error:?}); claiming it back"
            );
            displaced = taker;
            switch += 1;
        };

        if self.state.left_settled(lease).await {
            tokio::time::sleep(CONTENT_TYPE_GRACE).await;
        }
        let content_type = self.state.content_type();
        let refusal = if self.state.on_fake(lease) {
            myna_core::dbg_log!("inject", "acquire refused: no field took focus back");
            Some(InjectError::NoTarget)
        } else if !self.state.holds(lease) {
            myna_core::dbg_log!("inject", "acquire refused: focus moved while acquiring");
            Some(InjectError::FocusLost)
        } else if content_type.is_secure() {
            myna_core::dbg_log!("inject", "acquire refused: secure field {content_type:?}");
            Some(InjectError::SecureField)
        } else {
            None
        };
        if let Some(err) = refusal {
            self.rollback(lease).await;
            return Err(err);
        }

        myna_core::dbg_log!(
            "inject",
            "acquire ok: focus_received={focus_received} {content_type:?}"
        );
        Ok(Box::new(IbusTarget {
            conn: self.conn.clone(),
            state: Arc::clone(&self.state),
            lease,
            preedit_active: false,
            held: Vec::new(),
            held_preedit: None,
        }))
    }

    fn capabilities(&self) -> TextInputCapabilities {
        CAPABILITIES
    }

    fn activation(&self) -> Activation {
        activation_for(&self.state)
    }
}

/// One utterance's hold on the engine: writes only while its lease is held,
/// and on release hands back the input method the connection displaced, unless
/// a newer lease superseded it.
struct IbusTarget {
    conn: Connection,
    state: Arc<EngineState>,
    lease: u64,
    /// True while a preedit region is showing in the target (so `commit` and
    /// release clear it exactly when needed, never emitting redundant
    /// `HidePreeditText` signals).
    preedit_active: bool,
    /// Commits made while focus was away with no activation yet, in order.
    held: Vec<String>,
    /// The preedit asked for then, shown once they land.
    held_preedit: Option<String>,
}

impl std::fmt::Debug for IbusTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IbusTarget")
            .field("lease", &self.lease)
            .finish_non_exhaustive()
    }
}

impl IbusTarget {
    async fn emit(
        &self,
        member: &str,
        body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) -> zbus::Result<()> {
        self.conn
            .emit_signal(None::<&str>, ENGINE_PATH, ENGINE_IFACE, member, body)
            .await
    }

    /// Emit `HidePreeditText` if a preedit region is up and still ours.
    /// Best-effort; focus-out already discards it (`PREEDIT_MODE_CLEAR`).
    async fn hide_preedit(&mut self) {
        if std::mem::take(&mut self.preedit_active) && self.state.holds(self.lease) {
            drop(self.emit("HidePreeditText", &()).await);
        }
    }

    /// Whether another engine took the global one from us, which ends the
    /// lease. An engine the daemon cannot name is taken as still ours.
    async fn taken(&mut self) -> Result<bool, InjectError> {
        match global_engine_of(&self.conn).await? {
            Some(name) if name != ENGINE_NAME => {
                myna_core::dbg_log!(
                    "inject",
                    "IBus global engine is now {name:?}: ours was taken"
                );
                self.state.taken(self.lease);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Write what a blip held, now that focus is back.
    async fn flush(&mut self) -> Result<(), InjectError> {
        for text in std::mem::take(&mut self.held) {
            self.write(&text).await?;
        }
        if let Some(text) = self.held_preedit.take() {
            self.show_preedit(&text).await;
        }
        Ok(())
    }

    async fn write(&mut self, text: &str) -> Result<(), InjectError> {
        // A commit clears the preedit region (contract injector.md): the
        // volatile tail is superseded by stable text. The text goes first:
        // IBus's Wayland frontend turns each signal into its own
        // input-method transaction, and a client that acknowledges the
        // cleared preedit in between makes the compositor drop the commit
        // as stale. Clearing after the commit is safe there because
        // text-input-v3 drops the preedit with the commit. GTK, Qt and XIM
        // keep the preedit on CommitText, so the trailing hide is required.
        if !self.state.holds(self.lease) {
            myna_core::dbg_log!("inject", "commit REFUSED: focus lost");
            self.preedit_active = false;
            return Err(InjectError::FocusLost);
        }
        if text.is_empty() {
            self.hide_preedit().await;
            return Ok(());
        }
        // The content type can change after `acquire` (I5, FR-021).
        let content_type = self.state.content_type();
        if content_type.is_secure() {
            myna_core::dbg_log!("inject", "commit REFUSED: secure field {content_type:?}");
            self.hide_preedit().await;
            return Err(InjectError::SecureField);
        }
        self.state.wrote(self.lease);
        // Read at delivery, not acquisition: the Settings switch applies
        // even to a running dictation and to text held through a focus blip.
        // Ordinary streaming commits need no keyfile I/O or file monitor.
        let chat_newlines = !content_type.chat_like()
            || !text.contains(['\n', '\r'])
            || myna_settings::settings::Store::open()
                .and_then(|store| store.flag(myna_settings::settings::KEY_CHAT_NEWLINES))
                .unwrap_or(true);
        let folded = content_type.fold(text, chat_newlines);
        let text: &str = &folded;
        // One commit elsewhere: mutter keeps only the last of back-to-back
        // commits (mutter#5087), and XIM never reaches mutter's text-input.
        let pieces = match self.state.commit_limit() {
            Some(limit) => commit_pieces(text, limit),
            None => vec![text],
        };
        for piece in pieces {
            self.emit("CommitText", &(ibus_text(piece),))
                .await
                .map_err(|e| classify("CommitText", e))?;
        }
        self.hide_preedit().await;
        Ok(())
    }

    async fn show_preedit(&mut self, text: &str) {
        if !self.state.holds(self.lease) {
            myna_core::dbg_log!("inject", "preedit REFUSED: focus lost");
            return;
        }
        // Same guard as `commit` (F2/I5): never render even volatile text into
        // a known-secure field — preedit is still text in the target.
        let content_type = self.state.content_type();
        if content_type.is_secure() {
            myna_core::dbg_log!("inject", "preedit REFUSED: secure field {content_type:?}");
            return;
        }
        if text.is_empty() {
            self.hide_preedit().await;
            return;
        }
        // `UpdatePreeditText(IBusText, cursor_pos, visible, mode)` — the
        // region is *replaced* on each update (replacement-safe, R9), so
        // successive unstable hypotheses never accumulate. Cursor at the end
        // (chars). Mode is PREEDIT_CLEAR: focus-out must discard the volatile
        // text, never commit it.
        let cursor = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
        self.state.wrote(self.lease);
        match self
            .emit(
                "UpdatePreeditText",
                &(
                    ibus_preedit_text(text, self.state.preedit_hint()),
                    cursor,
                    true,
                    PREEDIT_MODE_CLEAR,
                ),
            )
            .await
        {
            Ok(()) => self.preedit_active = true,
            Err(e) => myna_core::dbg_log!("inject", "UpdatePreeditText failed: {e}"),
        }
    }
}

#[async_trait]
impl Target for IbusTarget {
    async fn commit(&mut self, text: &str) -> Result<(), InjectError> {
        // Before anything is held: held text would otherwise wait out a focus
        // blip that never ends.
        if self.taken().await? {
            self.held.clear();
            self.held_preedit = None;
            return Err(InjectError::FocusLost);
        }
        match self.state.standing(self.lease, false).await {
            Standing::Unsure => {
                self.held.push(text.to_owned());
                self.held_preedit = None;
                return Ok(());
            }
            Standing::Lost => {
                self.held.clear();
                self.held_preedit = None;
                myna_core::dbg_log!("inject", "commit REFUSED: focus lost");
                return Err(InjectError::FocusLost);
            }
            Standing::Held => {}
        }
        self.flush().await?;
        self.write(text).await
    }

    async fn set_preedit(&mut self, text: &str) {
        match self.state.standing(self.lease, false).await {
            Standing::Unsure => self.held_preedit = Some(text.to_owned()),
            Standing::Held if !self.held.is_empty() => {
                self.held_preedit = Some(text.to_owned());
            }
            Standing::Held => self.show_preedit(text).await,
            Standing::Lost => self.held_preedit = None,
        }
    }

    fn activated(&self) {
        self.state.activated(Some(self.lease));
    }

    fn char_before_cursor(&self) -> Option<char> {
        self.state.before_cursor(self.lease)
    }

    fn focus_events(&self) -> BoxStream<'static, FocusEvent> {
        self.state.loss(self.lease)
    }

    /// Flushes any commit held for a blip, clears the preedit, and restores
    /// the displaced input method unless a newer lease superseded this one.
    async fn release(mut self: Box<Self>) -> Result<(), InjectError> {
        let taken = self.taken().await;
        let result = if self.held.is_empty() {
            Ok(())
        } else {
            match taken {
                Err(err) => Err(err),
                Ok(false) if self.state.standing(self.lease, true).await == Standing::Held => {
                    self.held_preedit = None;
                    self.flush().await
                }
                Ok(_) => Err(InjectError::FocusLost),
            }
        };
        // Retired first: the restore focuses our engine out.
        let retired = self.state.retire(self.lease);
        if std::mem::take(&mut self.preedit_active) && retired == Retired::Held {
            drop(self.emit("HidePreeditText", &()).await);
        }
        match self.state.reclaim(retired) {
            Some(displaced) => {
                drop(call(&self.conn, "SetGlobalEngine", &(displaced,)).await);
            }
            None => myna_core::dbg_log!("inject", "release: nothing to restore ({retired:?})"),
        }
        result
    }
}

#[cfg(test)]
mod tests;
