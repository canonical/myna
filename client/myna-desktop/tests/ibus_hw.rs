//! Env-gated `IBus` integration suite (`MYNA_IBUS_TESTS=1`).
//!
//! The suite is a real `IBus` input-context client. `Field` creates and focuses
//! a context and observes what the daemon actually delivers to it, while
//! `IbusInjector` drives the engine side, so a case asserts the text that
//! reaches a field rather than that a signal was sent.
//!
//! It changes the global input engine, so run it only against the private
//! daemon `dev/gated-tests.sh` stands up, never a desktop session:
//!
//! ```sh
//! make test-client-gated
//! # or scoped, from client/ inside the workshop:
//! ../dev/gated-tests.sh cargo test -p myna-desktop --test ibus_hw
//! ```
//!
//! Cases share one daemon and one global input engine, so they take
//! `exclusive()` rather than relying on the caller passing `--test-threads=1`:
//! cargo-mutants runs a bare `cargo test`, and under it the suite went from
//! green to ten failures out of eleven. Every field is closed with its
//! content type reset first: when a focused context loses focus the daemon
//! copies its purpose and hints onto its fake context, which would otherwise
//! carry a PASSWORD into the next case.
//!
//! It skips cleanly when the gate is unset, so the suite compiles and runs as a
//! no-op offline. With the gate set and no daemon answering it FAILS: the gate
//! is a claim that the service is there, and a case that runs against no
//! daemon asserts nothing while reporting green.

#![expect(clippy::expect_used, reason = "integration test helpers")]
#![expect(clippy::panic, reason = "integration test helpers")]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{FutureExt, StreamExt};
use myna_desktop::inject::ibus::IbusInjector;
use myna_desktop::inject::{FocusEvent, InjectError, Injector, Target};
use myna_platform::conformance::text_input::{self as suite, FieldKind, FieldView};
use myna_settings::settings::{KEY_CHAT_NEWLINES, SCHEMA_ID, Store};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MessageStream};

const IBUS_SERVICE: &str = "org.freedesktop.IBus";
const IBUS_PATH: &str = "/org/freedesktop/IBus";
const IC_IFACE: &str = "org.freedesktop.IBus.InputContext";

/// `IBusCapabilite`: the field renders preedit itself and takes focus.
const CAP_PREEDIT_TEXT: u32 = 1 << 0;
const CAP_FOCUS: u32 = 1 << 3;
/// The field reports the text around its cursor when asked.
const CAP_SURROUNDING_TEXT: u32 = 1 << 5;

/// Served by ibus-engine-simple, which the headless daemon can spawn.
const PRIOR_ENGINE: &str = "xkb:us::eng";

/// Another input source, as the user picks one.
const PICKED_ENGINE: &str = "xkb:fr::fra";

/// The engine `IbusInjector` registers.
const MYNA_ENGINE: &str = "myna-stt";

/// Guards a hang only; every wait ends on the event it awaits.
const HANG_GUARD: Duration = Duration::from_secs(5);

/// How long a focus loss the engine already received may take to surface.
const NOTICE: Duration = Duration::from_secs(1);

const SENTINEL: &str = "after";

/// `IBusInputPurpose::PASSWORD`.
const PURPOSE_PASSWORD: u32 = 8;
/// `IBusInputHints::PRIVATE` and `HIDDEN_TEXT`.
const HINT_PRIVATE: u32 = 1 << 11;
const HINT_HIDDEN_TEXT: u32 = 1 << 12;

/// True when the `IBus` integration suite is enabled. Unset gate → skip.
fn ibus_enabled() -> bool {
    std::env::var("MYNA_IBUS_TESTS").as_deref() == Ok("1")
}

/// How the daemon this suite talks to is stood up, quoted in every "it is not
/// there" failure so the reader knows what to start.
const HOW_TO_RUN: &str = "dev/gated-tests.sh starts a private ibus-daemon on its own IBUS_ADDRESS \
     and only then sets the gate; run `make test-client-gated`";

/// The daemon the gate promises. `MYNA_IBUS_TESTS=1` is a claim that an `IBus`
/// daemon is serving on `IBUS_ADDRESS`; if none is, the cases below must fail
/// rather than skip — several of them are written to tolerate a field that
/// stays quiet, so an absent daemon would report green having asserted
/// nothing. One round trip, and it is the one a client really makes.
async fn require_ibus() {
    let address = std::env::var("IBUS_ADDRESS")
        .unwrap_or_else(|_| panic!("MYNA_IBUS_TESTS=1 but IBUS_ADDRESS is unset. {HOW_TO_RUN}"));
    let conn = zbus::conn::Builder::address(address.as_str())
        .unwrap_or_else(|e| panic!("IBUS_ADDRESS is not an address: {address} ({e})"))
        .build()
        .await
        .unwrap_or_else(|e| {
            panic!("MYNA_IBUS_TESTS=1 but no IBus daemon answers on {address} ({e}). {HOW_TO_RUN}")
        });
    // The call every client starts with, and the one `Field` makes. Not a
    // property read: a serving daemon answers `GlobalEngine` with an error
    // until something sets one. The context dies with this connection.
    conn.call_method(
        Some(IBUS_SERVICE),
        IBUS_PATH,
        Some(IBUS_SERVICE),
        "CreateInputContext",
        &("myna-ibus-hw-probe",),
    )
    .await
    .unwrap_or_else(|e| {
        panic!("the IBus daemon on {address} is connected but not serving ({e}). {HOW_TO_RUN}")
    });
}

/// Skip when the gate is unset, saying so; fail when it is set and the daemon
/// it promises is not there.
macro_rules! skip_unless_ibus {
    () => {
        if !ibus_enabled() {
            // cargo attributes this to the case it came from.
            eprintln!("skipped: set MYNA_IBUS_TESTS=1 (needs a running IBus daemon)");
            return;
        }
        require_ibus().await;
    };
}

/// One case at a time, whatever the harness does with threads. A tokio mutex,
/// not a std one: the guard is held across the case's awaits.
static DAEMON: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Hold the daemon for the rest of the case.
///
/// The daemon keeps the engine it displaced, and the last real one it saw, in
/// the session's runtime directory. A case starts without what an earlier one
/// left there, as a fresh login would.
async fn exclusive() -> tokio::sync::MutexGuard<'static, ()> {
    let guard = DAEMON.lock().await;
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        for name in ["myna-ibus-displaced", "myna-ibus-displaced-last"] {
            drop(std::fs::remove_file(std::path::Path::new(&dir).join(name)));
        }
    }
    guard
}

/// What the daemon delivered to a field.
#[derive(Debug, PartialEq)]
enum Seen {
    Commit(String),
    /// Text and the visible flag.
    Preedit(String, bool),
    HidePreedit,
}

/// The header fields a case reads, from the message's own bytes. Not
/// `Message::header`: ibus before 1.5.31 (noble ships 1.5.29) sends its
/// broadcasts from `org.freedesktop.IBus`, a SENDER that is no unique name,
/// and zbus 5.18 panics rebuilding a header that carries one.
struct Head {
    kind: zbus::message::Type,
    path: Option<String>,
    member: Option<String>,
    reply_serial: Option<u32>,
}

impl Head {
    fn of(msg: &zbus::Message) -> Self {
        type Raw = (u8, u8, u8, u8, u32, u32, Vec<(u8, OwnedValue)>);
        let ((.., fields), _): (Raw, usize) =
            msg.data().deserialize().expect("a D-Bus message header");
        let mut head = Self {
            kind: msg.message_type(),
            path: None,
            member: None,
            reply_serial: None,
        };
        for (code, value) in fields {
            match (code, &*value) {
                (1, Value::ObjectPath(path)) => head.path = Some(path.to_string()),
                (3, Value::Str(member)) => head.member = Some(member.to_string()),
                (5, Value::U32(serial)) => head.reply_serial = Some(*serial),
                _ => {}
            }
        }
        head
    }
}

/// A focused `IBus` input context, as a text field in an application holds one.
struct Field {
    conn: Connection,
    stream: MessageStream,
    ic: OwnedObjectPath,
}

impl Field {
    async fn open(purpose: u32, hints: u32) -> Self {
        Self::open_as("myna-ibus-hw", purpose, hints).await
    }

    /// A field whose context the daemon names `client` to the engine.
    async fn open_as(client: &str, purpose: u32, hints: u32) -> Self {
        let address = std::env::var("IBUS_ADDRESS").expect("IBUS_ADDRESS from dev/gated-tests.sh");
        Self::open_at(&address, client, purpose, hints).await
    }

    async fn open_at(address: &str, client: &str, purpose: u32, hints: u32) -> Self {
        let conn = zbus::conn::Builder::address(address)
            .expect("parse IBUS_ADDRESS")
            .max_queued(1024)
            .build()
            .await
            .expect("connect the field to IBus");
        // Opened before any call, so no signal to the context can be missed.
        let stream = MessageStream::from(&conn);
        let ic = conn
            .call_method(
                Some(IBUS_SERVICE),
                IBUS_PATH,
                Some(IBUS_SERVICE),
                "CreateInputContext",
                &(client,),
            )
            .await
            .expect("CreateInputContext")
            .body()
            .deserialize::<OwnedObjectPath>()
            .expect("input context path");
        let field = Self { conn, stream, ic };
        field
            .ic_call(
                IC_IFACE,
                "SetCapabilities",
                &(CAP_PREEDIT_TEXT | CAP_FOCUS,),
            )
            .await;
        field.set_content_type(purpose, hints).await;
        field.ic_call(IC_IFACE, "FocusIn", &()).await;
        field
    }

    async fn ic_call(
        &self,
        iface: &str,
        member: &str,
        body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) {
        self.conn
            .call_method(Some(IBUS_SERVICE), &self.ic, Some(iface), member, body)
            .await
            .unwrap_or_else(|e| panic!("{iface}.{member} on {}: {e}", self.ic));
    }

    /// The daemon takes the content type only as a write-only property.
    async fn set_content_type(&self, purpose: u32, hints: u32) {
        self.ic_call(
            "org.freedesktop.DBus.Properties",
            "Set",
            &(IC_IFACE, "ContentType", Value::from((purpose, hints))),
        )
        .await;
    }

    async fn focus_out(&self) {
        self.ic_call(IC_IFACE, "FocusOut", &()).await;
    }

    /// Make `PRIOR_ENGINE` global, so a target's `release` has one to restore.
    async fn use_prior_engine(&self) {
        self.conn
            .call_method(
                Some(IBUS_SERVICE),
                IBUS_PATH,
                Some(IBUS_SERVICE),
                "SetGlobalEngine",
                &(PRIOR_ENGINE,),
            )
            .await
            .expect("SetGlobalEngine to the prior engine");
        let named = global_engine().await;
        assert_eq!(
            named.as_deref(),
            Some(PRIOR_ENGINE),
            "the daemon answered GetGlobalEngine with: {}",
            self.global_engine_answer().await
        );
    }

    /// What `GetGlobalEngine` answers now, an error as its text: the injector
    /// reads any error as no engine, so a failed read cannot be told from an
    /// empty one.
    async fn global_engine_answer(&self) -> String {
        match self
            .conn
            .call_method(
                Some(IBUS_SERVICE),
                IBUS_PATH,
                Some(IBUS_SERVICE),
                "GetGlobalEngine",
                &(),
            )
            .await
        {
            Ok(msg) => format!("{:?}", msg.body()),
            Err(e) => format!("error {e}"),
        }
    }

    /// Receive the daemon's `GlobalEngineChanged` broadcasts.
    async fn watch_global_engine(&self) {
        self.conn
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "AddMatch",
                &("type='signal',interface='org.freedesktop.IBus',member='GlobalEngineChanged'",),
            )
            .await
            .expect("AddMatch GlobalEngineChanged");
    }

    /// Wait for `GlobalEngineChanged(engine)`. The daemon emits it once the
    /// engine is attached to the focused context and focused, before it
    /// answers `SetGlobalEngine`.
    async fn wait_global_engine(&mut self, engine: &str) {
        let stream = &mut self.stream;
        let changed = async move {
            while let Some(msg) = stream.next().await {
                let msg = msg.expect("message from IBus");
                let head = Head::of(&msg);
                if head.kind == zbus::message::Type::Signal
                    && head.member.as_deref() == Some("GlobalEngineChanged")
                    && msg.body().deserialize::<String>().ok().as_deref() == Some(engine)
                {
                    return;
                }
            }
            panic!("IBus closed the field's connection");
        };
        tokio::time::timeout(HANG_GUARD, changed)
            .await
            .unwrap_or_else(|_| panic!("global engine never became {engine}"));
    }

    /// Drop what the daemon delivered so far, unread.
    fn forget_delivered(&mut self) {
        self.stream = MessageStream::from(&self.conn);
    }

    /// Wait for the daemon to emit `member` to this field.
    async fn wait_signal(&mut self, member: &str) {
        let ic = self.ic.clone();
        let stream = &mut self.stream;
        let seen = async move {
            while let Some(msg) = stream.next().await {
                let msg = msg.expect("message from IBus");
                let head = Head::of(&msg);
                if head.kind == zbus::message::Type::Signal
                    && head.path.as_deref() == Some(ic.as_str())
                    && head.member.as_deref() == Some(member)
                {
                    return;
                }
            }
            panic!("IBus closed the field's connection");
        };
        tokio::time::timeout(HANG_GUARD, seen)
            .await
            .unwrap_or_else(|_| panic!("{member} never reached {}", self.ic));
    }

    async fn next(&mut self) -> Seen {
        self.next_within(HANG_GUARD)
            .await
            .unwrap_or_else(|| panic!("nothing delivered to {} within {HANG_GUARD:?}", self.ic))
    }

    /// What the daemon delivers to this field next, if anything does within
    /// `wait`.
    async fn next_within(&mut self, wait: Duration) -> Option<Seen> {
        let ic = self.ic.clone();
        let stream = &mut self.stream;
        let seen = async move {
            while let Some(msg) = stream.next().await {
                let msg = msg.expect("message from IBus");
                let head = Head::of(&msg);
                if head.kind != zbus::message::Type::Signal
                    || head.path.as_deref() != Some(ic.as_str())
                {
                    continue;
                }
                let body = msg.body();
                match head.member.as_deref() {
                    Some("CommitText") => {
                        let text: OwnedValue = body.deserialize().expect("CommitText (v)");
                        return Seen::Commit(ibus_text(text));
                    }
                    Some("UpdatePreeditText") => {
                        let (text, _cursor, visible): (OwnedValue, u32, bool) =
                            body.deserialize().expect("UpdatePreeditText (vub)");
                        let text = ibus_text(text);
                        // The daemon's clear on every engine switch; it carries
                        // no text, and Myna hides preedit rather than send it.
                        if text.is_empty() && !visible {
                            continue;
                        }
                        return Seen::Preedit(text, visible);
                    }
                    Some("HidePreeditText") => return Seen::HidePreedit,
                    _ => {}
                }
            }
            panic!("IBus closed the field's connection");
        };
        tokio::time::timeout(wait, seen).await.ok()
    }

    /// Prove nothing reached the field since the last `next`: the sentinel
    /// travels the same ordered path, so anything sent before it arrives first.
    async fn expect_only_sentinel(&mut self, target: &mut dyn Target) {
        target.commit(SENTINEL).await.expect("commit the sentinel");
        assert_eq!(self.next().await, Seen::Commit(SENTINEL.into()));
    }

    async fn close(self) {
        self.set_content_type(0, 0).await;
        // Refocus so the reset reaches the fake context even after a focus_out.
        self.ic_call(IC_IFACE, "FocusIn", &()).await;
        self.focus_out().await;
        self.ic_call("org.freedesktop.IBus.Service", "Destroy", &())
            .await;
    }
}

/// What a field shows, rebuilt from what the daemon delivered to it.
#[derive(Debug, Default)]
struct Shown {
    text: String,
    preedit: String,
    preedit_visible: bool,
}

impl Shown {
    fn view(&self) -> FieldView {
        FieldView {
            text: self.text.clone(),
            preedit: if self.preedit_visible {
                self.preedit.clone()
            } else {
                String::new()
            },
        }
    }
}

/// `VoidSymbol` released: a key no engine acts on.
const VOID_SYMBOL: u32 = 0xff_ffff;
const RELEASE_MASK: u32 = 1 << 30;

impl Field {
    /// Apply one message the daemon sent this field to `shown`.
    fn apply(&self, msg: &zbus::Message, shown: &mut Shown) {
        let head = Head::of(msg);
        if head.kind != zbus::message::Type::Signal
            || head.path.as_deref() != Some(self.ic.as_str())
        {
            return;
        }
        let body = msg.body();
        match head.member.as_deref() {
            Some("CommitText") => {
                let text: OwnedValue = body.deserialize().expect("CommitText (v)");
                shown.text.push_str(&ibus_text(text));
            }
            Some("UpdatePreeditText") => {
                let (text, _cursor, visible): (OwnedValue, u32, bool) =
                    body.deserialize().expect("UpdatePreeditText (vub)");
                shown.preedit = ibus_text(text);
                shown.preedit_visible = visible;
            }
            Some("ShowPreeditText") => shown.preedit_visible = true,
            Some("HidePreeditText") => shown.preedit_visible = false,
            _ => {}
        }
    }

    /// Everything the engine sent before now. A key event travels daemon ->
    /// engine -> daemon, so its reply reaches the field after anything the
    /// engine emitted ahead of answering it.
    async fn settle(&mut self, shown: &mut Shown) {
        let reply = self
            .conn
            .call_method(
                Some(IBUS_SERVICE),
                &self.ic,
                Some(IC_IFACE),
                "ProcessKeyEvent",
                &(VOID_SYMBOL, 0u32, RELEASE_MASK),
            )
            .await
            .expect("ProcessKeyEvent");
        let call = Head::of(&reply).reply_serial;
        let ours = |msg: &zbus::Message| {
            let head = Head::of(msg);
            head.kind == zbus::message::Type::MethodReturn && head.reply_serial == call
        };
        loop {
            let msg = tokio::time::timeout(HANG_GUARD, self.stream.next())
                .await
                .expect("the key event's reply within the hang guard")
                .expect("IBus closed the field's connection")
                .expect("message from IBus");
            if ours(&msg) {
                return;
            }
            self.apply(&msg, shown);
        }
    }

    /// What has already arrived, for a field without focus: the daemon
    /// routes nothing to it any more, so there is nothing to wait for.
    fn drain(&mut self, shown: &mut Shown) {
        while let Some(Some(msg)) = self.stream.next().now_or_never() {
            self.apply(&msg.expect("message from IBus"), shown);
        }
    }
}

/// The conformance suite's hand on a [`Field`], shared with the fixture so it
/// can close the field once the check is over.
struct SuiteField {
    field: Arc<tokio::sync::Mutex<Option<Field>>>,
    focused: bool,
    shown: Shown,
}

#[async_trait]
impl suite::Field for SuiteField {
    async fn lose_focus(&mut self) {
        let mut field = self.field.lock().await;
        let field = field.as_mut().expect("an open field");
        field.focus_out().await;
        self.focused = false;
    }

    async fn focus(&mut self) {
        let mut field = self.field.lock().await;
        let field = field.as_mut().expect("an open field");
        field.ic_call(IC_IFACE, "FocusIn", &()).await;
        self.focused = true;
    }

    async fn blip(&mut self) {
        let mut field = self.field.lock().await;
        let field = field.as_mut().expect("an open field");
        field.focus_out().await;
        tokio::time::sleep(BLIP).await;
        field.ic_call(IC_IFACE, "FocusIn", &()).await;
    }

    async fn grab(&mut self) {
        let mut field = self.field.lock().await;
        let field = field.as_mut().expect("an open field");
        field.focus_out().await;
    }

    async fn ungrab(&mut self) {
        let mut field = self.field.lock().await;
        let field = field.as_mut().expect("an open field");
        field.ic_call(IC_IFACE, "FocusIn", &()).await;
    }

    async fn turn_secure(&mut self) {
        let mut field = self.field.lock().await;
        let field = field.as_mut().expect("an open field");
        field.set_content_type(PURPOSE_PASSWORD, 0).await;
    }

    async fn observe(&mut self) -> Option<FieldView> {
        let mut field = self.field.lock().await;
        let field = field.as_mut().expect("an open field");
        if self.focused {
            field.settle(&mut self.shown).await;
        } else {
            field.drain(&mut self.shown);
        }
        Some(self.shown.view())
    }
}

/// One focused `IBus` field and a fresh `IbusInjector` per check; the field of
/// the check before is closed first, so no content type outlives it.
#[derive(Default)]
struct IbusFixture {
    open: Option<Arc<tokio::sync::Mutex<Option<Field>>>>,
}

impl IbusFixture {
    async fn close(&mut self) {
        if let Some(open) = self.open.take() {
            if let Some(field) = open.lock().await.take() {
                field.close().await;
            }
        }
    }
}

#[async_trait]
impl suite::Fixture for IbusFixture {
    async fn setup(&mut self, kind: FieldKind) -> (Box<dyn Injector>, Box<dyn suite::Field>) {
        self.close().await;
        let purpose = match kind {
            FieldKind::Plain => 0,
            FieldKind::Secure => PURPOSE_PASSWORD,
        };
        let (field, injector) = session(purpose, 0).await;
        let field = Arc::new(tokio::sync::Mutex::new(Some(field)));
        self.open = Some(Arc::clone(&field));
        let field = SuiteField {
            field,
            focused: true,
            shown: Shown::default(),
        };
        (Box::new(injector), Box::new(field))
    }
}

/// The string field of a serialized `IBusText`.
fn ibus_text(value: OwnedValue) -> String {
    let Value::Structure(s) = Value::from(value) else {
        panic!("not an IBusText");
    };
    match s.fields().get(2) {
        Some(Value::Str(text)) => text.to_string(),
        other => panic!("IBusText without a string: {other:?}"),
    }
}

/// A serialized `IBusText` carrying `text`, as a client sends it.
fn ibus_text_value(text: &str) -> Value<'static> {
    let attributes = zbus::zvariant::StructureBuilder::new()
        .add_field("IBusAttrList".to_string())
        .add_field(std::collections::HashMap::<String, Value<'static>>::new())
        .add_field(Vec::<Value<'static>>::new())
        .build()
        .expect("IBusAttrList");
    Value::from(
        zbus::zvariant::StructureBuilder::new()
            .add_field("IBusText".to_string())
            .add_field(std::collections::HashMap::<String, Value<'static>>::new())
            .add_field(text.to_string())
            .append_field(Value::Value(Box::new(Value::from(attributes))))
            .build()
            .expect("IBusText"),
    )
}

async fn global_engine() -> Option<String> {
    IbusInjector::connect()
        .await
        .expect("connect to IBus daemon")
        .global_engine()
        .await
}

/// A focused field of the given content type, the prior engine global, and an
/// injector whose next acquire is a steady-state one. Each connection's first
/// activation is not: ibus 1.5.29 focuses a newly registered engine with a
/// plain `FocusIn` and names no context until focus moves, which the cases on
/// a fresh daemon cover. So the injector acquires and releases once first.
async fn session(purpose: u32, hints: u32) -> (Field, IbusInjector) {
    let mut field = Field::open(purpose, hints).await;
    field.use_prior_engine().await;
    let mut injector = IbusInjector::connect()
        .await
        .expect("connect to IBus daemon");
    let primed = match injector.acquire().await {
        Ok(target) => {
            drop(target.release().await);
            "acquired and released".to_owned()
        }
        Err(e) => format!("the acquire failed: {e:?}"),
    };
    assert_eq!(
        global_engine().await.as_deref(),
        Some(PRIOR_ENGINE),
        "after the priming acquire: {primed}"
    );
    field.forget_delivered();
    (field, injector)
}

async fn assert_acquire_refused(injector: &mut IbusInjector) {
    let acquired = injector.acquire().await;
    assert!(
        matches!(acquired, Err(InjectError::SecureField)),
        "acquire must refuse a secure field: {acquired:?}"
    );
    assert_eq!(
        global_engine().await.as_deref(),
        Some(PRIOR_ENGINE),
        "a refused acquire restores the prior engine"
    );
}

/// Commit `text` until its result is `refused`, bounded: the daemon writes the
/// content type to the engine asynchronously. Every accepted commit must reach
/// the field. Returns whether the wanted result was seen.
async fn commit_until(
    field: &mut Field,
    target: &mut dyn Target,
    text: &str,
    refused: bool,
) -> bool {
    for _ in 0..100 {
        match target.commit(text).await {
            Err(InjectError::SecureField) if refused => return true,
            Err(InjectError::SecureField) => {}
            Ok(()) => {
                assert_eq!(field.next().await, Seen::Commit(text.into()));
                if !refused {
                    return true;
                }
            }
            Err(other) => panic!("commit {text:?}: {other:?}"),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// Wait for the daemon's asynchronous content-type forwarding by observing
/// the committed output, draining each probe before retrying.
async fn commit_until_output(
    field: &mut Field,
    target: &mut dyn Target,
    text: &str,
    expected: &str,
) {
    for _ in 0..100 {
        target
            .commit(text)
            .await
            .expect("commit content-type probe");
        if field.next().await == Seen::Commit(expected.into()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("content-type update never produced {expected:?} for {text:?}");
}

/// The gate read both ways: unset, the suite skips and says so; set, the
/// daemon it promises answers the connection every other case makes.
#[tokio::test]
async fn the_daemon_the_gate_promises_is_serving() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let injector = IbusInjector::connect().await.unwrap_or_else(|e| {
        panic!("MYNA_IBUS_TESTS=1 but IbusInjector cannot connect ({e}). {HOW_TO_RUN}")
    });
    assert_eq!(
        injector.capabilities(),
        myna_desktop::inject::ibus::CAPABILITIES
    );
}

#[tokio::test]
async fn ordinary_field_receives_preedit_and_commit() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");

    target.set_preedit("hel").await;
    assert_eq!(field.next().await, Seen::Preedit("hel".into(), true));
    target.commit("hello").await.expect("commit hello");
    // The text comes before the clear: over IBus's Wayland frontend each
    // signal is its own input-method transaction, and a clear the client
    // acknowledges first makes the compositor drop the text that follows.
    assert_eq!(field.next().await, Seen::Commit("hello".into()));
    assert_eq!(field.next().await, Seen::HidePreedit);
    // No preedit is up, so clearing it sends nothing.
    target.set_preedit("").await;
    field.expect_only_sentinel(target.as_mut()).await;

    drop(target.release().await);
    assert_eq!(
        global_engine().await.as_deref(),
        Some(PRIOR_ENGINE),
        "release restores the prior engine"
    );
    field.close().await;
}

/// 600 characters of numbered words, more than two XIM pieces' worth.
/// `IBus`'s Wayland input method, Plasma's, types every key an engine declines
/// through the global engine's layout, so a named one replaced the user's for
/// as long as a dictation ran.
#[tokio::test]
async fn the_engine_leaves_the_keyboard_layout_to_the_user() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (field, mut injector) = session(0, 0).await;
    let target = injector.acquire().await.expect("acquire an ordinary field");

    let reply = field
        .conn
        .call_method(
            Some(IBUS_SERVICE),
            IBUS_PATH,
            Some(IBUS_SERVICE),
            "GetGlobalEngine",
            &(),
        )
        .await
        .expect("GetGlobalEngine");
    let desc = Value::from(reply.body().deserialize::<OwnedValue>().expect("an engine"));
    let Value::Structure(desc) = desc else {
        panic!("not an IBusEngineDesc: {desc:?}");
    };
    assert_eq!(desc.fields().get(2), Some(&Value::from(MYNA_ENGINE)));
    assert_eq!(desc.fields().get(9), Some(&Value::from("default")));
    drop(target.release().await);
}

fn long_text() -> String {
    use std::fmt::Write as _;
    (1..=120).fold(String::new(), |mut out, i| {
        write!(out, "w{i:03} ").expect("String write is infallible");
        out
    })
}

/// #73: an XIM client's long commit arrives in pieces a Windows application
/// under Wine reads whole, each ending between words.
#[tokio::test]
async fn a_long_commit_reaches_an_xim_field_in_pieces() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let mut field = Field::open_as("xim", 0, 0).await;
    field.use_prior_engine().await;
    let mut injector = IbusInjector::connect()
        .await
        .expect("connect to IBus daemon");
    let mut target = injector.acquire().await.expect("acquire the XIM field");

    let text = long_text();
    target.commit(&text).await.expect("commit the long text");
    let mut pieces: Vec<String> = Vec::new();
    while pieces.concat().len() < text.len() {
        match field.next().await {
            Seen::Commit(piece) => pieces.push(piece),
            other @ (Seen::Preedit(..) | Seen::HidePreedit) => {
                panic!("expected a commit piece, got {other:?}")
            }
        }
    }
    assert_eq!(pieces.concat(), text);
    assert_eq!(pieces.len(), 3, "{pieces:?}");
    assert!(pieces.iter().all(|p| p.encode_utf16().count() <= 255));
    assert!(pieces.iter().all(|p| p.ends_with(' ')), "{pieces:?}");
    field.expect_only_sentinel(target.as_mut()).await;

    drop(target.release().await);
    field.close().await;
}

/// Any other field gets the long commit as one: on GNOME Wayland mutter keeps
/// only the last of back-to-back commits.
#[tokio::test]
async fn a_long_commit_reaches_any_other_field_whole() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");

    let text = long_text();
    target.commit(&text).await.expect("commit the long text");
    assert_eq!(field.next().await, Seen::Commit(text));
    field.expect_only_sentinel(target.as_mut()).await;

    drop(target.release().await);
    field.close().await;
}

/// The engine asks for the field's surrounding text on focus, and the target
/// reports the character before the cursor, which separates a dictation from
/// the one before it.
#[tokio::test]
async fn the_field_reports_the_text_before_its_cursor() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    field
        .ic_call(
            IC_IFACE,
            "SetCapabilities",
            &(CAP_PREEDIT_TEXT | CAP_FOCUS | CAP_SURROUNDING_TEXT,),
        )
        .await;
    // The daemon also asks on an activation that first reads `FocusId`, so
    // only a later one, with both answers cached, shows the engine asking.
    injector
        .acquire()
        .await
        .expect("acquire an ordinary field")
        .release()
        .await
        .expect("release");
    field.forget_delivered();
    let target = injector.acquire().await.expect("acquire it again");
    assert_eq!(target.char_before_cursor(), None, "the field has not said");

    field.wait_signal("RequireSurroundingText").await;
    let text = "how things turned.";
    let cursor = u32::try_from(text.chars().count()).unwrap();
    field
        .ic_call(
            IC_IFACE,
            "SetSurroundingText",
            &(ibus_text_value(text), cursor, cursor),
        )
        .await;
    let mut before = None;
    for _ in 0..100 {
        before = target.char_before_cursor();
        if before.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(before, Some('.'));

    drop(target.release().await);
    field.close().await;
}

#[tokio::test]
async fn focus_leaving_the_field_ends_the_session() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (field, mut injector) = session(0, 0).await;
    let target = injector.acquire().await.expect("acquire an ordinary field");
    let mut events = target.focus_events();

    field.focus_out().await;
    let event = tokio::time::timeout(HANG_GUARD, events.next())
        .await
        .expect("a focus event within the hang guard");
    assert_eq!(event, Some(FocusEvent::FocusOut));

    drop(target.release().await);
    field.close().await;
}

/// How long an X11 key grab holds focus off the field: a key tap.
const BLIP: Duration = Duration::from_millis(150);

/// When the key's command reaches the daemon after the `FocusOut` its grab
/// caused: 5-9 ms through gdbus, about 80 ms through `myna.toggle` (Xubuntu).
const EDGE_AFTER: Duration = Duration::from_millis(20);

/// A global key grab on X11 sends the focused window `FocusOut`, then `FocusIn`
/// once the key is released, and the toolkit relays both to the same input
/// context; the key's Toggle arrives in between. Text written before the
/// Toggle is held, text after it waits, and both land once focus is back.
#[tokio::test]
async fn a_focus_blip_around_an_activation_is_not_a_loss() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");
    let mut events = target.focus_events();
    target
        .commit("before")
        .await
        .expect("commit before the blip");
    assert_eq!(field.next().await, Seen::Commit("before".into()));

    field.focus_out().await;
    tokio::time::sleep(EDGE_AFTER).await;
    let held = target.commit("held").await;
    target.set_preedit("draft").await;
    target.activated();
    let refocus = async {
        tokio::time::sleep(BLIP).await;
        field.ic_call(IC_IFACE, "FocusIn", &()).await;
    };
    let (during, ()) = tokio::join!(target.commit("during"), refocus);
    held.expect("a commit before the Toggle is held");
    during.expect("a commit after the Toggle lands once focus is back");
    assert_eq!(field.next().await, Seen::Commit("held".into()));
    assert_eq!(field.next().await, Seen::Preedit("draft".into(), true));
    assert_eq!(field.next().await, Seen::Commit("during".into()));
    assert_eq!(field.next().await, Seen::HidePreedit);
    field.expect_only_sentinel(target.as_mut()).await;
    assert!(
        events.next().now_or_never().is_none(),
        "the blip was reported as a focus loss"
    );

    drop(target.release().await);
    field.close().await;
}

/// An ibus-daemon of the case's own, so it has never activated Myna's engine.
struct FreshDaemon {
    child: std::process::Child,
    address: String,
    dir: std::path::PathBuf,
}

impl FreshDaemon {
    async fn start() -> Self {
        let dir = std::env::temp_dir().join(format!("myna-fresh-ibus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory for the daemon");
        let address = format!("unix:path={}/bus", dir.display());
        let child = std::process::Command::new("ibus-daemon")
            .args([
                "--panel",
                "disable",
                "--config",
                "disable",
                "--address",
                &address,
            ])
            .env("XDG_CONFIG_HOME", &dir)
            .env("XDG_CACHE_HOME", &dir)
            // It refuses to start where a client would find another daemon.
            .env_remove("IBUS_ADDRESS")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start ibus-daemon");
        let daemon = Self {
            child,
            address,
            dir,
        };
        let serving = async {
            loop {
                if let Ok(builder) = zbus::conn::Builder::address(daemon.address.as_str()) {
                    if builder.build().await.is_ok() {
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(HANG_GUARD, serving)
            .await
            .expect("the fresh ibus-daemon never served");
        daemon
    }
}

impl Drop for FreshDaemon {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
        drop(std::fs::remove_dir_all(&self.dir));
    }
}

/// The first dictation after ibus-daemon starts, by a key on X11. The daemon
/// has not read the engine's `FocusId`, so it focuses the engine with a plain
/// `FocusIn` on the fake context the key's grab holds focused; noble's ibus
/// then sends `FocusOutId(fake)`, `FocusInId(field)` at the key's release.
/// The dictation reaches the field.
#[tokio::test]
async fn the_first_activation_on_a_fresh_daemon_reaches_the_field() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let daemon = FreshDaemon::start().await;
    let mut field = Field::open_at(&daemon.address, "myna-ibus-hw", 0, 0).await;
    // The grab: focus leaves the field for the daemon's fake context.
    field.focus_out().await;
    let address = daemon.address.as_str().try_into().expect("address");
    let mut injector = IbusInjector::connect_to(address)
        .await
        .expect("connect to the fresh daemon");

    let release = async {
        tokio::time::sleep(BLIP).await;
        field.ic_call(IC_IFACE, "FocusIn", &()).await;
    };
    let (acquired, ()) = tokio::join!(injector.acquire(), release);
    let mut target = acquired.expect("acquire on a fresh daemon");
    let mut events = target.focus_events();
    // Held if the field's focus has not reached the engine yet.
    target
        .commit("first")
        .await
        .expect("commit the first dictation");
    target.commit(" words").await.expect("commit more");
    tokio::time::sleep(EDGE_AFTER).await;
    assert!(
        events.next().now_or_never().is_none(),
        "the key's release was reported as a focus loss"
    );
    drop(target.release().await);
    assert_eq!(field.next().await, Seen::Commit("first".into()));
    assert_eq!(field.next().await, Seen::Commit(" words".into()));
}

/// Same first-activation X11 key-grab path, against a password field held past
/// `CONTENT_TYPE_GRACE`: `acquire` must still wait for the field's own
/// `ContentType` after the grab releases and refuse it at `acquire`.
#[tokio::test]
async fn the_first_activation_on_a_fresh_daemon_refuses_a_password_field() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let daemon = FreshDaemon::start().await;
    let field = Field::open_at(&daemon.address, "myna-ibus-hw", 0, 0).await;
    field.focus_out().await;
    let address = daemon.address.as_str().try_into().expect("address");
    let mut injector = IbusInjector::connect_to(address)
        .await
        .expect("connect to the fresh daemon");

    let release = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        field.ic_call(IC_IFACE, "FocusIn", &()).await;
        // Toolkits write ContentType asynchronously right after FocusIn
        // (well within CONTENT_TYPE_GRACE = 50 ms).
        tokio::time::sleep(Duration::from_millis(5)).await;
        field.set_content_type(PURPOSE_PASSWORD, 0).await;
    };
    let (acquired, ()) = tokio::join!(injector.acquire(), release);
    assert!(
        matches!(acquired, Err(InjectError::SecureField)),
        "expected SecureField refusal at acquire, got {acquired:?}"
    );
    field.close().await;
}

/// A start key held past the grace: the grab keeps the fake context focused
/// until it is released, and its repeats, signalled while the injector
/// acquires, keep the acquire waiting for the field.
#[tokio::test]
async fn a_start_key_held_past_the_grace_still_reaches_the_field() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    field.focus_out().await;
    let activation = injector.activation();
    let hold = async {
        let held = tokio::time::Instant::now();
        while held.elapsed() < Duration::from_millis(2000) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            activation.signal();
        }
        field.ic_call(IC_IFACE, "FocusIn", &()).await;
    };
    let (acquired, ()) = tokio::join!(injector.acquire(), hold);
    let mut target = acquired.expect("acquire with the key held");
    target.commit("held").await.expect("commit after the hold");
    drop(target.release().await);
    assert_eq!(field.next().await, Seen::Commit("held".into()));
    field.close().await;
}

/// Text held through a blip lands at release when nothing is written after.
#[tokio::test]
async fn text_held_through_a_blip_lands_at_release() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");

    field.focus_out().await;
    tokio::time::sleep(EDGE_AFTER).await;
    target.commit("held").await.expect("held");
    target.activated();
    tokio::time::sleep(BLIP).await;
    field.ic_call(IC_IFACE, "FocusIn", &()).await;
    target.release().await.expect("held text lands at release");
    assert_eq!(field.next().await, Seen::Commit("held".into()));
    field.close().await;
}

/// Focus leaves without an activation during `Finalizing` (past the `Release`
/// edge's `ACTIVATION_WINDOW`) right before `Final` + `Done` arrive. `commit`
/// holds the text while `Unsure`, the session completes before `focus_events`
/// fires, and `release` resolves the blip as a loss: the indicator must report
/// "Focus lost", never `Hidden`.
#[tokio::test]
async fn focus_lost_right_before_completion_reports_focus_lost_not_hidden() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, injector) = session(0, 0).await;
    let focus_field = field.conn.clone();
    let ic = field.ic.clone();
    let indicator = myna_desktop::indicator::mock::MockIndicator::new();
    let states = indicator.log();

    let session = move |tx: tokio::sync::mpsc::Sender<myna_orchestrator::OrchestratorEvent>| {
        drop(tx.try_send(myna_orchestrator::OrchestratorEvent::Ready));
        let stop = myna_orchestrator::StopHandle::default();
        let stop2 = stop.clone();
        let focus_field = focus_field.clone();
        let ic = ic.clone();
        let run: myna_desktop::SessionRun = Box::pin(async move {
            while !stop2.is_stopped() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // Past ACTIVATION_WINDOW (500 ms) from the Release edge, as a
            // batch decode is, then the user Alt-Tabs away right before Done.
            tokio::time::sleep(Duration::from_millis(550)).await;
            focus_field
                .call_method(Some(IBUS_SERVICE), &ic, Some(IC_IFACE), "FocusOut", &())
                .await
                .expect("FocusOut");
            tokio::time::sleep(EDGE_AFTER).await;
            drop(
                tx.send(myna_orchestrator::OrchestratorEvent::Final(
                    "hello world".into(),
                ))
                .await,
            );
            drop(
                tx.send(myna_orchestrator::OrchestratorEvent::Done(
                    "hello world".into(),
                ))
                .await,
            );
            Ok(myna_orchestrator::SessionOutcome::Completed {
                transcript: "hello world".into(),
            })
        });
        (run, stop)
    };

    let mut controller = myna_desktop::DesktopController::builder()
        .trigger(myna_orchestrator::ScriptedTrigger::new([
            myna_desktop::TriggerEdge::Press,
            myna_desktop::TriggerEdge::Release,
        ]))
        .injector(injector)
        .indicator(indicator)
        .session(session)
        .build();
    controller.run().await;

    let seen = states.lock().unwrap().clone();
    assert!(
        !seen.contains(&myna_desktop::IndicatorState::Hidden),
        "must never claim a clean insertion (Hidden) when held text was lost: {seen:?}"
    );
    assert_eq!(
        seen.last(),
        Some(&myna_desktop::IndicatorState::recoverable("Focus lost")),
        "expected Focus lost notice, got {seen:?}"
    );
    assert_eq!(
        field.next_within(Duration::from_millis(50)).await,
        None,
        "dropped text must never reach the field"
    );
    field.close().await;
}

/// A dictation whose steps hold text ends in one commit with everything not
/// yet typed: mutter keeps only the last of two commits it gets within one
/// dispatch (mutter#5087), which lost the first chunk when the settled
/// sentences and the rest went a few ms apart.
#[tokio::test]
async fn the_stop_sends_one_commit_holding_all_the_text() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, injector) = session(0, 0).await;

    let session = move |tx: tokio::sync::mpsc::Sender<myna_orchestrator::OrchestratorEvent>| {
        let stop = myna_orchestrator::StopHandle::default();
        let stopped = stop.clone();
        let run: myna_desktop::SessionRun = Box::pin(async move {
            while !stopped.is_stopped() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            for event in [
                myna_orchestrator::OrchestratorEvent::Final("One. Two. Three.".into()),
                myna_orchestrator::OrchestratorEvent::Transcribing,
                myna_orchestrator::OrchestratorEvent::Final(" Four. Five.".into()),
                myna_orchestrator::OrchestratorEvent::Transcribing,
            ] {
                drop(tx.send(event).await);
            }
            Ok(myna_orchestrator::SessionOutcome::Completed {
                transcript: String::new(),
            })
        });
        (run, stop)
    };
    let mut controller = myna_desktop::DesktopController::builder()
        .trigger(myna_orchestrator::ScriptedTrigger::new([
            myna_desktop::TriggerEdge::Press,
            myna_desktop::TriggerEdge::Release,
        ]))
        .injector(injector)
        .indicator(myna_desktop::indicator::mock::MockIndicator::new())
        .session(session)
        .processor(Holds)
        .build();
    controller.run().await;

    assert_eq!(
        field.next().await,
        Seen::Commit("One. Two. Three. Four. Five.".into())
    );
    assert_eq!(
        field.next_within(Duration::from_millis(200)).await,
        None,
        "the stop sent a second commit"
    );
    field.close().await;
}

/// Steps that hold the text and change nothing.
struct Holds;

#[async_trait::async_trait]
impl myna_desktop::process::pipeline::Processor for Holds {
    fn holds(&self) -> bool {
        true
    }
    async fn process(&mut self, text: String) -> String {
        text
    }
}

/// Without an activation the same calls may be an application moving focus
/// between fields that share its context, so they end the dictation and
/// nothing written meanwhile lands.
#[tokio::test]
async fn a_focus_blip_without_an_activation_ends_the_dictation() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");
    let mut events = target.focus_events();

    field.focus_out().await;
    tokio::time::sleep(EDGE_AFTER).await;
    drop(target.commit("stray").await);
    tokio::time::sleep(BLIP).await;
    field.ic_call(IC_IFACE, "FocusIn", &()).await;
    let event = tokio::time::timeout(NOTICE, events.next()).await;
    assert_eq!(event, Ok(Some(FocusEvent::FocusOut)));
    let committed = target.commit("stray").await;
    assert!(
        matches!(committed, Err(InjectError::FocusLost)),
        "{committed:?}"
    );
    let seen = sentinel_via_fresh_acquire(&mut field, &mut injector, Some(target)).await;
    assert_eq!(seen, Seen::Commit(SENTINEL.into()));
    field.close().await;
}

/// Focus that does not come back within the grace is a loss, even around an
/// activation, and the commit held for it is refused, never written late.
#[tokio::test]
async fn focus_gone_past_the_grace_is_a_loss() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");
    let mut events = target.focus_events();

    field.focus_out().await;
    tokio::time::sleep(EDGE_AFTER).await;
    target.activated();
    let committed = target.commit("held").await;
    assert!(
        matches!(committed, Err(InjectError::FocusLost)),
        "{committed:?}"
    );
    let event = tokio::time::timeout(NOTICE, events.next()).await;
    assert_eq!(event, Ok(Some(FocusEvent::FocusOut)));

    field.ic_call(IC_IFACE, "FocusIn", &()).await;
    let seen = sentinel_via_fresh_acquire(&mut field, &mut injector, Some(target)).await;
    assert_eq!(seen, Seen::Commit(SENTINEL.into()));
    field.close().await;
}

/// A target whose lease a newer acquire superseded no longer owns anything:
/// releasing it must leave the engine alone, because the live target is still
/// writing into the user's field with it. The restoration responsibility moves
/// to the live target rather than dying with the superseded one: the engine the
/// connection displaced is the user's own, never ours, whichever release ends
/// up handing it back.
#[tokio::test]
async fn releasing_a_superseded_target_leaves_the_live_engine_alone() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let superseded = injector.acquire().await.expect("acquire the field");
    let mut live = injector
        .acquire()
        .await
        .expect("acquire it again, superseding the first lease");

    drop(superseded.release().await);
    assert_eq!(
        global_engine().await.as_deref(),
        Some(MYNA_ENGINE),
        "the superseded target restored the engine from under the live one"
    );
    live.commit("still ours").await.expect("commit while live");
    assert_eq!(field.next().await, Seen::Commit("still ours".into()));

    live.release().await.expect("release");
    assert_eq!(
        global_engine().await.as_deref(),
        Some(PRIOR_ENGINE),
        "the last release must hand back the user's own input method, not ours"
    );
    field.close().await;
}

/// The hide on release is conditional on this target actually showing a
/// preedit region: a live one is cleared, and a target that showed none sends
/// nothing ahead of the next utterance's text.
#[tokio::test]
async fn release_clears_a_live_preedit_and_sends_nothing_without_one() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire the field");
    target.set_preedit("unstable").await;
    assert_eq!(field.next().await, Seen::Preedit("unstable".into(), true));

    drop(target.release().await);
    assert_eq!(
        field.next().await,
        Seen::HidePreedit,
        "release left the volatile region showing in the field"
    );

    // Nothing is showing now, so the next release must emit no hide at all.
    // The sentinel travels the same ordered path, so a stray one arrives first.
    let quiet = injector.acquire().await.expect("reacquire the field");
    let seen = sentinel_via_fresh_acquire(&mut field, &mut injector, Some(quiet)).await;
    assert_eq!(
        seen,
        Seen::Commit(SENTINEL.into()),
        "release hid a preedit region it never showed"
    );

    field.close().await;
}

#[tokio::test]
async fn text_never_follows_focus_into_another_field() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (first, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire the first field");

    let mut events = target.focus_events();
    first.focus_out().await;
    let mut other = Field::open(0, 0).await;
    // Held, at most, while the daemon's calls are in flight.
    let committed = target.commit("stray").await;
    let event = tokio::time::timeout(NOTICE, events.next()).await;
    assert_eq!(event, Ok(Some(FocusEvent::FocusOut)));
    let refused = target.commit("stray").await;
    assert!(
        matches!(refused, Err(InjectError::FocusLost)),
        "commit after focus left the acquired field must fail: {refused:?}"
    );

    let seen = sentinel_via_fresh_acquire(&mut other, &mut injector, Some(target)).await;
    assert_eq!(
        seen,
        Seen::Commit(SENTINEL.into()),
        "text acquired for the first field reached the other one (commit returned {committed:?})"
    );

    other.close().await;
    first.close().await;
}

#[tokio::test]
async fn focus_lost_while_acquiring_is_not_missed() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut first, injector) = session(0, 0).await;
    first.watch_global_engine().await;
    let acquiring = tokio::spawn(async move {
        let mut injector = injector;
        let acquired = injector.acquire().await;
        (injector, acquired)
    });

    first.wait_global_engine(MYNA_ENGINE).await;
    first.focus_out().await;
    assert!(
        !acquiring.is_finished(),
        "the FocusOut must reach the engine while acquire is still running"
    );
    let (mut injector, mut acquired) = acquiring.await.expect("acquire task");

    let noticed = match &acquired {
        Err(_) => true,
        Ok(target) => {
            let mut events = target.focus_events();
            matches!(
                tokio::time::timeout(NOTICE, events.next()).await,
                Ok(Some(FocusEvent::FocusOut))
            )
        }
    };
    let mut other = Field::open(0, 0).await;
    let committed = match &mut acquired {
        Ok(target) => Some(target.commit("stray").await),
        Err(_) => None,
    };
    let acquired_as = format!("{acquired:?}");
    let seen = sentinel_via_fresh_acquire(&mut other, &mut injector, acquired.ok()).await;
    assert!(
        noticed && seen == Seen::Commit(SENTINEL.into()),
        "focus lost during acquire: acquire returned {acquired_as}, loss noticed: {noticed}, \
         commit returned {committed:?}, then the other field saw {seen:?}"
    );

    other.close().await;
    first.close().await;
}

/// Release `earlier`, acquire `field` afresh and commit the sentinel. It
/// travels the injector's connection after anything committed earlier, so
/// `field` sees that first if it received it.
async fn sentinel_via_fresh_acquire(
    field: &mut Field,
    injector: &mut IbusInjector,
    earlier: Option<Box<dyn Target>>,
) -> Seen {
    if let Some(earlier) = earlier {
        drop(earlier.release().await);
    }
    let mut target = injector
        .acquire()
        .await
        .expect("reacquire for the sentinel");
    target.commit(SENTINEL).await.expect("commit the sentinel");
    let seen = field.next().await;
    drop(target.release().await);
    seen
}

#[tokio::test]
async fn password_field_is_refused_at_acquire() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(PURPOSE_PASSWORD, 0).await;
    assert_acquire_refused(&mut injector).await;

    field.set_content_type(0, 0).await;
    let mut target = injector
        .acquire()
        .await
        .expect("acquire the field once ordinary");
    field.expect_only_sentinel(target.as_mut()).await;

    drop(target.release().await);
    field.close().await;
}

#[tokio::test]
async fn field_turning_secure_mid_session_gets_no_text() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");
    target.commit("hello").await.expect("commit hello");
    assert_eq!(field.next().await, Seen::Commit("hello".into()));

    // PASSWORD rather than HIDDEN_TEXT: the daemon masks preedit and re-sends
    // it when HIDDEN_TEXT changes, which would muddy the sentinel.
    field.set_content_type(PURPOSE_PASSWORD, 0).await;
    assert!(
        commit_until(&mut field, target.as_mut(), "probe", true).await,
        "commit never refused the field after it turned secure"
    );
    target.set_preedit("secret").await;
    let committed = target.commit("secret").await;
    assert!(
        matches!(committed, Err(InjectError::SecureField)),
        "commit into a secure field: {committed:?}"
    );

    field.set_content_type(0, 0).await;
    assert!(
        commit_until(&mut field, target.as_mut(), SENTINEL, false).await,
        "commit never accepted the field after it turned ordinary"
    );

    drop(target.release().await);
    field.close().await;
}

#[tokio::test]
async fn pin_field_marked_hidden_text_is_refused() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    // GNOME Shell forwards a Wayland PIN as purpose 0 with PRIVATE|HIDDEN_TEXT.
    let (field, mut injector) = session(0, HINT_PRIVATE | HINT_HIDDEN_TEXT).await;
    assert_acquire_refused(&mut injector).await;

    field.close().await;
}

/// A `FREE_FORM` context without hints keeps command breaks by default.
/// Turning the switch off folds them immediately on the same lease.
#[tokio::test]
async fn chat_field_keeps_command_breaks_by_default_with_live_opt_out() {
    struct ResetChatNewlines;
    impl Drop for ResetChatNewlines {
        fn drop(&mut self) {
            // Do not panic during unwinding, but report cleanup failures.
            let result = std::process::Command::new("gsettings")
                .env("GSETTINGS_BACKEND", "keyfile")
                .args(["reset", SCHEMA_ID, KEY_CHAT_NEWLINES])
                .status();
            if !result.as_ref().is_ok_and(std::process::ExitStatus::success) {
                eprintln!("failed to reset {KEY_CHAT_NEWLINES}: {result:?}");
            }
        }
    }
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let setting = |args: &[&str]| {
        assert!(
            std::process::Command::new("gsettings")
                .env("GSETTINGS_BACKEND", "keyfile")
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    // Created before changing the key, and dropped before the serial lock.
    let _reset = ResetChatNewlines;
    // gated-tests.sh gives this process an isolated keyfile and schema.
    let store = Store::open().expect("the gated suite installs the schema");
    assert_eq!(store.flag(KEY_CHAT_NEWLINES), Some(true));
    // IBus FREE_FORM is 0, not 1 (ALPHA). Without MULTILINE this
    // may be a chat composer where a newline sends the message.
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire a chat field");
    target
        .commit("Hello\n\nthere")
        .await
        .expect("commit paragraph command output");
    assert_eq!(field.next().await, Seen::Commit("Hello\n\nthere".into()));
    target
        .commit("\n")
        .await
        .expect("commit new line command output");
    assert_eq!(field.next().await, Seen::Commit("\n".into()));
    // Settings applies without reacquiring the field or restarting Myna.
    setting(&["set", SCHEMA_ID, KEY_CHAT_NEWLINES, "false"]);
    target.commit("Hello\n\nthere").await.unwrap();
    assert_eq!(field.next().await, Seen::Commit("Hello  there".into()));
    target.commit("\n").await.unwrap();
    assert_eq!(field.next().await, Seen::Commit(" ".into()));
    // The same lease observes field-purpose changes too: documents that
    // explicitly advertise MULTILINE keep their layout with the switch off.
    field.set_content_type(0, 1 << 14).await;
    commit_until_output(
        &mut field,
        target.as_mut(),
        "Hello\n\nthere",
        "Hello\n\nthere",
    )
    .await;
    // Terminals are protected even when the chat override is enabled.
    setting(&["reset", SCHEMA_ID, KEY_CHAT_NEWLINES]);
    field.set_content_type(0, 0).await;
    target.commit("\n").await.unwrap();
    assert_eq!(field.next().await, Seen::Commit("\n".into()));
    field.set_content_type(10, 0).await; // TERMINAL
    commit_until_output(&mut field, target.as_mut(), "ls\n\trm\r", "ls  rm ").await;
    drop(target.release().await);
    field.close().await;
}

#[tokio::test]
async fn private_field_is_not_refused() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, HINT_PRIVATE).await;
    let mut target = injector.acquire().await.expect("acquire a private field");
    target.commit("hello").await.expect("commit hello");
    assert_eq!(field.next().await, Seen::Commit("hello".into()));

    drop(target.release().await);
    field.close().await;
}

/// The suite every text input backend passes, against the real engine and
/// a real input context: one suite, every backend.
#[tokio::test]
async fn the_ibus_backend_conforms() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let mut fixture = IbusFixture::default();
    let report = suite::run(&mut fixture).await;
    fixture.close().await;
    assert_eq!(
        report.passed,
        [
            "commits_reach_a_plain_field",
            "no_commit_after_focus_loss",
            "late_focus_streams_still_report_the_loss",
            "a_focused_target_reports_nothing",
            "a_newer_target_supersedes_the_older",
            "release_after_focus_loss_then_reacquire",
            "a_focus_blip_with_an_activation_is_not_a_loss",
            "a_focus_blip_without_an_activation_is_a_loss",
            "a_blip_kept_alive_by_continued_activation_is_not_a_loss",
            "secure_fields_are_refused",
            "a_field_turning_secure_is_refused",
            "commit_clears_the_preedit",
            "no_preedit_after_focus_loss",
            "release_clears_the_preedit",
        ]
    );
    assert!(report.unobserved.is_empty(), "{report:?}");
    assert_eq!(report.not_applicable, ["preedit_without_support_is_inert"]);
}

/// Live **visual** probe for the preedit path (R9): shows an underlined
/// preedit, replaces it, then commits — while you watch a real focused field.
/// Run it and click into any editable text field when prompted:
///
/// ```text
/// MYNA_IBUS_TESTS=1 cargo test --workspace --test ibus_hw \
///     ibus_preedit_visual_probe -- --ignored --nocapture
/// ```
///
/// Expected: "unstable one" appears underlined in the field, is *replaced* by
/// "unstable two", then disappears as "probe: committed." is inserted. If the
/// text appears but is NOT underlined, the app renders preedit without
/// attributes (fine); if nothing appears, the app/daemon drops
/// `UpdatePreeditText` - report which app you focused. Takes over the global
/// IME for ~12 s (same caveat as every test in this file).
#[tokio::test]
#[ignore = "manual: needs a person watching a focused field"]
async fn ibus_preedit_visual_probe() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    eprintln!("preedit probe: click into an editable text field — acquiring in 5 s…");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let mut injector = IbusInjector::connect()
        .await
        .expect("connect to IBus daemon");
    let mut target = match injector.acquire().await {
        Ok(target) => target,
        Err(other) => panic!("unexpected acquire error: {other:?}"),
    };
    eprintln!(">>> showing preedit 'unstable one' (3 s)");
    target.set_preedit("unstable one").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    eprintln!(">>> replacing with 'unstable two' (3 s)");
    target.set_preedit("unstable two").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    eprintln!(">>> committing 'probe: committed.' — preedit must clear");
    target.commit("probe: committed.").await.expect("commit");
    tokio::time::sleep(Duration::from_secs(1)).await;
    drop(target.release().await);
    eprintln!("probe done — was the preedit visible and underlined?");
}

/// The first acquire after ibus-daemon starts, as after every restart. The
/// daemon calls `CreateEngine` within the `SetGlobalEngine` round trip; an
/// object server not yet listening drops it, and the daemon fails the switch
/// after 15 s. Lost a few times in 60 on a loaded machine.
#[tokio::test]
async fn the_first_acquire_on_a_fresh_daemon_is_answered() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let mut hung = 0;
    for _ in 0..40 {
        let daemon = FreshDaemon::start().await;
        let field = Field::open_at(&daemon.address, "myna-ibus-hw", 0, 0).await;
        let address = daemon.address.as_str().try_into().expect("address");
        let mut injector = IbusInjector::connect_to(address)
            .await
            .expect("connect to the fresh daemon");
        match tokio::time::timeout(HANG_GUARD, injector.acquire()).await {
            Ok(acquired) => {
                acquired
                    .expect("acquire a plain field")
                    .release()
                    .await
                    .expect("release");
            }
            Err(_) => hung += 1,
        }
        field.close().await;
    }
    assert_eq!(hung, 0, "first acquires on a fresh daemon that hung");
}

/// Make `engine` global from a connection of the field's own, as GNOME Shell
/// does when it re-applies the user's input source after `IBus` restarts, or
/// when the user picks another source.
async fn shell_sets_global_engine(conn: &Connection, engine: &str) -> zbus::Result<()> {
    conn.call_method(
        Some(IBUS_SERVICE),
        IBUS_PATH,
        Some(IBUS_SERVICE),
        "SetGlobalEngine",
        &(engine,),
    )
    .await
    .map(drop)
}

/// The daemon's `GlobalEngineChanged` broadcasts, in the order it sent them:
/// the one record of which engine became global first that does not depend
/// on when the test's own calls were answered.
struct EngineLog {
    stream: MessageStream,
    _conn: Connection,
}

impl EngineLog {
    async fn open(address: &str) -> Self {
        let conn = zbus::conn::Builder::address(address)
            .expect("parse IBUS_ADDRESS")
            .max_queued(1024)
            .build()
            .await
            .expect("connect the engine log to IBus");
        let stream = MessageStream::from(&conn);
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "AddMatch",
            &("type='signal',interface='org.freedesktop.IBus',member='GlobalEngineChanged'",),
        )
        .await
        .expect("AddMatch GlobalEngineChanged");
        Self {
            stream,
            _conn: conn,
        }
    }

    /// What was broadcast so far, once the daemon has been quiet for `quiet`.
    async fn drain(&mut self, quiet: Duration) -> Vec<String> {
        let mut engines = Vec::new();
        while let Ok(Some(msg)) = tokio::time::timeout(quiet, self.stream.next()).await {
            let msg = msg.expect("message from IBus");
            if Head::of(&msg).member.as_deref() == Some("GlobalEngineChanged") {
                engines.extend(msg.body().deserialize::<String>().ok());
            }
        }
        engines
    }
}

/// The Shell re-applying the input source just after the first press on a
/// fresh daemon, as it does after every `IBus` restart. Whichever switch wins,
/// the press acquires and its text reaches the field: the acquire claims the
/// engine back once rather than failing the press, or committing into
/// nowhere. The release hands the Shell's source back, unless the Shell's
/// switch landed between the acquire reading the global engine and switching:
/// then the switch displaced an engine it never learnt of, and ours stays.
/// A switch that becomes global after ours is a takeover, not this race: it
/// ends the lease, so the commit is refused. Which came first is read from
/// the daemon's broadcasts, not from when the test's own calls were answered,
/// which a loaded machine reorders.
#[tokio::test]
async fn an_engine_taken_while_acquiring_is_claimed_back() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let mut failed = Vec::new();
    for trial in 0..40u64 {
        let daemon = FreshDaemon::start().await;
        let mut field = Field::open_at(&daemon.address, "myna-ibus-hw", 0, 0).await;
        let mut log = EngineLog::open(&daemon.address).await;
        let address = daemon.address.as_str().try_into().expect("address");
        let mut injector = IbusInjector::connect_to(address)
            .await
            .expect("connect to the fresh daemon");
        let shell = async {
            tokio::time::sleep(Duration::from_millis(trial)).await;
            drop(shell_sets_global_engine(&field.conn, PRIOR_ENGINE).await);
        };
        let (acquired, ()) =
            tokio::join!(tokio::time::timeout(HANG_GUARD, injector.acquire()), shell);
        let Ok(Ok(mut target)) = acquired else {
            eprintln!("trial {trial}: acquire {acquired:?}");
            failed.push(trial);
            field.close().await;
            continue;
        };
        let committed = target.commit("kept").await;
        let seen = field.next_within(NOTICE).await;
        let became = log.drain(Duration::from_millis(200)).await;
        drop(target.release().await);
        let restored = injector.global_engine().await;
        eprintln!(
            "trial {trial}: commit {committed:?}, field saw {seen:?}, \
             global {became:?}, then {restored:?}"
        );
        let ours = became.iter().rposition(|e| e == MYNA_ENGINE);
        let shells = became.iter().rposition(|e| e == PRIOR_ENGINE);
        let taken_after = matches!(committed, Err(InjectError::FocusLost))
            && matches!((ours, shells), (Some(ours), Some(shells)) if shells > ours);
        let delivered = committed.is_ok() && seen == Some(Seen::Commit("kept".into()));
        if !(delivered || taken_after)
            || !matches!(restored.as_deref(), Some(PRIOR_ENGINE | MYNA_ENGINE))
        {
            failed.push(trial);
        }
        field.close().await;
    }
    assert!(
        failed.is_empty(),
        "presses that did not reach the field, by shell delay in ms: {failed:?}"
    );
}

/// Acquire while a rival makes `PICKED_ENGINE` global each time ours becomes
/// global, `takes` times. The injector is handed back alive: the daemon
/// clears the global engine when its connection closes.
async fn acquire_against_a_rival(
    takes: usize,
) -> (Result<Box<dyn Target>, InjectError>, Field, IbusInjector) {
    let (mut field, mut injector) = session(0, 0).await;
    field.watch_global_engine().await;
    let rival = async {
        for _ in 0..takes {
            field.wait_global_engine(MYNA_ENGINE).await;
            shell_sets_global_engine(&field.conn, PICKED_ENGINE)
                .await
                .expect("the rival's switch");
        }
    };
    let (acquired, ()) = tokio::join!(
        async {
            tokio::time::timeout(HANG_GUARD, injector.acquire())
                .await
                .expect("acquire within the hang guard")
        },
        rival
    );
    field.forget_delivered();
    (acquired, field, injector)
}

/// Another source picked over the switch, as the user may just after the
/// press: the acquire claims the engine back, and the release restores that
/// source, the latest one, not the one before the press.
#[tokio::test]
async fn an_engine_taken_once_while_acquiring_is_claimed_back_and_restored() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (acquired, mut field, _injector) = acquire_against_a_rival(1).await;
    let mut target = acquired.expect("claimed back");
    target.commit("kept").await.expect("commit");
    assert_eq!(field.next().await, Seen::Commit("kept".into()));
    target.release().await.expect("release");
    assert_eq!(global_engine().await.as_deref(), Some(PICKED_ENGINE));
    field.close().await;
}

/// `set_preedit` returns `()`, so it must never flush `self.held` and discard
/// a commit failure: if the field turned secure during the blip, `release`
/// still surfaces `Err(SecureField)`.
#[tokio::test]
async fn a_preedit_after_a_blip_does_not_swallow_a_held_commits_refusal() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");

    field.focus_out().await;
    tokio::time::sleep(EDGE_AFTER).await;
    target.commit("held").await.expect("held");
    target.activated();
    field.ic_call(IC_IFACE, "FocusIn", &()).await;
    tokio::time::sleep(EDGE_AFTER).await;
    // Focus is back with "held" still queued: preedit waits behind it rather
    // than rendering ahead of uncommitted text or flushing and dropping errors.
    target.set_preedit("draft").await;
    assert_eq!(
        field.next_within(Duration::from_millis(50)).await,
        None,
        "preedit must wait behind held commits"
    );
    field.set_content_type(PURPOSE_PASSWORD, 0).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    target.set_preedit("draft2").await;

    let released = target.release().await;
    assert!(
        matches!(released, Err(InjectError::SecureField)),
        "set_preedit swallowed the held commit's refusal: {released:?}"
    );
    assert_eq!(
        field.next_within(Duration::from_millis(50)).await,
        None,
        "nothing may reach the secure field"
    );
    field.close().await;
}

/// An engine that takes the global one back from every switch: the acquire
/// claims it back once, then gives the press up as `FocusLost` and leaves
/// that engine global, rather than fighting it.
#[tokio::test]
async fn an_engine_that_takes_it_twice_wins() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (acquired, field, _injector) = acquire_against_a_rival(2).await;
    assert!(
        matches!(acquired, Err(InjectError::FocusLost)),
        "claimed back once, then refused: {acquired:?}"
    );
    assert_eq!(global_engine().await.as_deref(), Some(PICKED_ENGINE));
    field.close().await;
}

/// The daemon's broadcasts never reach the injector's connection. Before
/// 1.5.31 ibus-daemon sends them from `org.freedesktop.IBus`, no unique name,
/// and zbus 5.18 panics on that sender in the task that reads the connection,
/// once any match rule is registered on it, as its object server's is: a
/// signal subscription there would leave every later call unanswered.
#[tokio::test]
async fn the_injector_outlives_the_daemons_broadcasts() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let field = Field::open(0, 0).await;
    let mut injector = IbusInjector::connect()
        .await
        .expect("connect to IBus daemon");
    for engine in [PICKED_ENGINE, PRIOR_ENGINE, PICKED_ENGINE, PRIOR_ENGINE] {
        shell_sets_global_engine(&field.conn, engine)
            .await
            .expect("a switch, which the daemon broadcasts");
    }
    let asked = tokio::time::timeout(HANG_GUARD, injector.global_engine()).await;
    assert_eq!(asked, Ok(Some(PRIOR_ENGINE.to_string())));
    let target = tokio::time::timeout(HANG_GUARD, injector.acquire())
        .await
        .expect("acquire answered")
        .expect("acquire");
    drop(target.release().await);
    field.close().await;
}

/// The user picks another input source mid-dictation. The next commit ends
/// the dictation instead of being held as through a focus blip, and the
/// release leaves the user's choice alone rather than switching back to the
/// engine the dictation displaced.
#[tokio::test]
async fn an_input_source_picked_mid_dictation_ends_it_and_is_kept() {
    skip_unless_ibus!();
    let _serial = exclusive().await;
    let (mut field, mut injector) = session(0, 0).await;
    let mut target = injector.acquire().await.expect("acquire an ordinary field");
    let mut events = target.focus_events();
    target
        .commit("before")
        .await
        .expect("commit before the switch");
    assert_eq!(field.next().await, Seen::Commit("before".into()));

    shell_sets_global_engine(&field.conn, PICKED_ENGINE)
        .await
        .expect("the user's switch");
    assert!(
        matches!(target.commit("after").await, Err(InjectError::FocusLost)),
        "a commit after the switch is refused, not held through a blip"
    );
    assert_eq!(
        events.next().now_or_never(),
        Some(Some(FocusEvent::FocusOut)),
        "the refusal ends the dictation"
    );
    drop(target.release().await);
    assert_eq!(
        global_engine().await.as_deref(),
        Some(PICKED_ENGINE),
        "the release switched the user's input source back"
    );
    field.close().await;
}
