//! `IBus` D-Bus engine/factory objects and shared async lease state.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::stream::{self, BoxStream, StreamExt};
use tokio::sync::watch;
use zbus::zvariant::OwnedValue;

use crate::inject::{Activation, FocusEvent};

use super::lease::{
    ACTIVATION_WINDOW, Binding, ContentType, Context, FOCUS_BLIP_GRACE, Fake, FocusChange, Lease,
    Retired, SHELL_CLIENT, Standing, XIM_CLIENT, XIM_COMMIT_UNITS,
};
use super::{ENGINE_NAME, ENGINE_PATH, char_before};

/// Shared engine state: the daemon's focus calls and `ContentType` writes land
/// on the object; this state relays them to the injector and its targets.
pub(super) struct EngineState {
    /// The current lease. A `watch` retains it, so a wait or focus stream that
    /// starts late still observes a change: the daemon focuses the engine
    /// *during* the `SetGlobalEngine` round trip, before `acquire` waits.
    pub(super) lease: watch::Sender<Lease>,
    /// Source of lease ids for this engine. Only targets born here consult it.
    next_lease: AtomicU64,
    /// Source of blip ids, so a grace ends only the absence it was set for.
    next_blip: AtomicU64,
    /// Where a blip's grace runs out: the daemon's focus calls arrive on
    /// zbus's executor, which has no timer of tokio's. Without one, focus
    /// leaving is a loss at once.
    runtime: Option<tokio::runtime::Handle>,
    /// The input method our activation displaced, held until some release
    /// hands it back. It is the connection's, not one utterance's: a target
    /// that supersedes another finds `myna-stt` global and must not take that
    /// for the user's engine.
    displaced: Mutex<Option<String>>,
}

impl EngineState {
    pub(super) fn new() -> Self {
        Self {
            lease: watch::Sender::new(Lease::new(0, Binding::Lost)),
            next_lease: AtomicU64::new(1),
            next_blip: AtomicU64::new(1),
            runtime: tokio::runtime::Handle::try_current().ok(),
            displaced: Mutex::new(None),
        }
    }

    /// Mint the lease for the next target, ending any earlier one.
    pub(super) fn mint(&self) -> u64 {
        let id = self.next_lease.fetch_add(1, Ordering::Relaxed);
        self.lease
            .send_replace(Lease::new(id, Binding::Pending(Fake::None)));
        id
    }

    pub(super) fn holds(&self, id: u64) -> bool {
        self.lease.borrow().held_by(id)
    }

    pub(super) fn focus(self: &Arc<Self>, change: FocusChange<'_>) {
        let blip = self.next_blip.fetch_add(1, Ordering::Relaxed);
        let mut began = false;
        self.lease.send_modify(|lease| {
            let before = lease.binding.clone();
            lease.focus(change, blip);
            began = lease.away() == Some(blip);
            myna_core::dbg_log!(
                "inject",
                "lease {}: {change:?} (blip {blip}): {before:?} -> {:?}",
                lease.id,
                lease.binding
            );
        });
        if !began {
            return;
        }
        match &self.runtime {
            Some(runtime) => {
                let state = Arc::clone(self);
                runtime.spawn(async move {
                    let since = tokio::time::Instant::now();
                    tokio::time::sleep(ACTIVATION_WINDOW).await;
                    state.expire(blip, false);
                    while let Some(deadline) = state.blip_deadline(blip, since) {
                        if tokio::time::Instant::now() >= deadline {
                            state.expire(blip, true);
                            break;
                        }
                        tokio::time::sleep_until(deadline).await;
                    }
                });
            }
            None => self.expire(blip, true),
        }
    }

    /// When focus away in `blip` since `since` becomes a loss: the grace from
    /// then or from the last activation, whichever is later, so a held key's
    /// repeats keep it open. `None` once the blip is over.
    fn blip_deadline(
        &self,
        blip: u64,
        since: tokio::time::Instant,
    ) -> Option<tokio::time::Instant> {
        let lease = self.lease.borrow();
        (lease.away() == Some(blip)).then(|| {
            let last = lease.activated_at.map_or(since, |at| at.max(since));
            last + FOCUS_BLIP_GRACE
        })
    }

    /// End the lease if it is still away in `blip`, and, short of the grace,
    /// `even_activated`.
    pub(super) fn expire(&self, blip: u64, even_activated: bool) {
        self.lease.send_if_modified(|lease| {
            let expired = lease.away() == Some(blip)
                && (even_activated
                    || matches!(
                        lease.binding,
                        Binding::Away {
                            activated: false,
                            ..
                        }
                    ));
            if expired {
                myna_core::dbg_log!(
                    "inject",
                    "lease {}: blip {blip} expired ({:?}, last activation {:?} ago)",
                    lease.id,
                    lease.binding,
                    lease.activated_at.map(|at| at.elapsed())
                );
                lease.binding = if matches!(lease.binding, Binding::Left { .. }) {
                    Binding::NoField
                } else {
                    Binding::Lost
                };
            }
            expired
        });
    }

    /// Lease `id` put text or a preedit in front of the daemon.
    pub(super) fn wrote(&self, id: u64) {
        self.lease.send_if_modified(|lease| {
            if lease.id == id {
                if let Binding::Unnamed { wrote } = &mut lease.binding {
                    *wrote = true;
                }
            }
            false
        });
    }

    /// The user used Myna's activation while lease `id` (or any current lease
    /// when `None`) is held.
    pub(super) fn activated(&self, id: Option<u64>) {
        self.lease.send_if_modified(|lease| {
            let held = lease.held_by(id.unwrap_or(lease.id));
            if held {
                lease.activated();
            }
            held
        });
    }

    /// Where lease `id` stands for a write, waiting out a blip that came with
    /// an activation; with `sure`, any blip.
    pub(super) async fn standing(&self, id: u64, sure: bool) -> Standing {
        let mut rx = self.lease.subscribe();
        let mut standing = Standing::Lost;
        drop(
            rx.wait_for(|lease| match lease.standing(id) {
                Some(Standing::Unsure) if sure => false,
                Some(now) => {
                    standing = now;
                    true
                }
                None => false,
            })
            .await,
        );
        standing
    }

    /// Record the focused field's surrounding text, reduced at once to the
    /// one character the spacing needs. Ignored unless a lease is focused:
    /// anything earlier belongs to a field no lease writes to.
    pub(super) fn surrounding(&self, before_cursor: Option<char>) {
        self.lease.send_if_modified(|lease| {
            if matches!(
                lease.binding,
                Binding::Unnamed { .. } | Binding::Context { .. }
            ) {
                lease.before_cursor = before_cursor;
            }
            false
        });
    }

    /// The character before the cursor, while lease `id` is held.
    pub(super) fn before_cursor(&self, id: u64) -> Option<char> {
        let lease = self.lease.borrow();
        lease.before_cursor.filter(|_| lease.held_by(id))
    }

    /// End lease `id`, saying what ending it found.
    pub(super) fn retire(&self, id: u64) -> Retired {
        let mut retired = Retired::Superseded;
        self.lease.send_if_modified(|lease| {
            if lease.id != id {
                return false;
            }
            let held = lease.held_by(id);
            retired = if held { Retired::Held } else { Retired::Lost };
            lease.binding = Binding::Lost;
            held
        });
        retired
    }

    /// Another engine is global while lease `id` writes: on GNOME, the Shell
    /// re-applying its input source after `IBus` restarts, or the user picking
    /// another. The daemon tells our engine no more than a focus blip would,
    /// so this is found by asking it. The lease ends, and so does the restore
    /// the connection owed, which would undo that choice.
    pub(super) fn taken(&self, id: u64) {
        self.lease.send_if_modified(|lease| {
            let held = lease.held_by(id);
            if held {
                lease.binding = Binding::Lost;
            }
            held
        });
        *self
            .displaced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Record the engine an activation displaces, `current` being what
    /// `GetGlobalEngine` named just before the switch. Ours means an earlier
    /// activation is still standing: what it displaced is what the user is
    /// owed, so it is kept. `myna-stt` is never something to restore.
    pub(super) fn displace(&self, current: Option<String>) {
        if let Some(name) = current.filter(|n| !n.is_empty() && n != ENGINE_NAME) {
            *self
                .displaced
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(name);
        }
    }

    /// The engine a retiring target hands back, consuming the responsibility
    /// so no later release switches again. A superseded target takes nothing:
    /// the lease that displaced it in turn owes the restore.
    pub(super) fn reclaim(&self, retired: Retired) -> Option<String> {
        retired
            .restores()
            .then(|| {
                self.displaced
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            })
            .flatten()
    }

    /// Whether the daemon focused the engine for lease `id`, waiting up to
    /// `FOCUS_WAIT`, or on the fake context up to `FOCUS_BLIP_GRACE` from the
    /// start or the last activation.
    pub(super) async fn focus_arrived(&self, id: u64) -> bool {
        let mut rx = self.lease.subscribe();
        let started = tokio::time::Instant::now();
        loop {
            let Some(deadline) = rx.borrow().pending_deadline(id, started) else {
                break;
            };
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            drop(
                tokio::time::timeout_at(
                    deadline,
                    rx.wait_for(|l| l.pending_deadline(id, started) != Some(deadline)),
                )
                .await,
            );
        }
        let mut settled = false;
        self.lease.send_if_modified(|lease| {
            if lease.id != id {
                return false;
            }
            match lease.binding {
                Binding::Pending(Fake::Held) => {
                    lease.binding = Binding::NoField;
                    true
                }
                Binding::Pending(_) => {
                    lease.binding = Binding::Unfocused;
                    true
                }
                Binding::Unnamed { .. }
                | Binding::Left { .. }
                | Binding::Context { .. }
                | Binding::Away { .. }
                | Binding::Unfocused
                | Binding::Lost
                | Binding::NoField => {
                    settled = true;
                    false
                }
            }
        });
        settled
    }

    /// Wait while lease `id` is `Left`: a field focused within the blip's
    /// grace binds it (and owes `CONTENT_TYPE_GRACE`), else the blip ends it.
    pub(super) async fn left_settled(&self, id: u64) -> bool {
        if !matches!(self.lease.borrow().binding, Binding::Left { .. }) {
            return false;
        }
        let mut rx = self.lease.subscribe();
        drop(
            rx.wait_for(|l| l.id != id || !matches!(l.binding, Binding::Left { .. }))
                .await,
        );
        self.holds(id)
    }

    /// Whether lease `id` never got past the daemon's fake context.
    pub(super) fn on_fake(&self, id: u64) -> bool {
        let lease = self.lease.borrow();
        lease.id == id
            && matches!(
                lease.binding,
                Binding::Pending(Fake::Held) | Binding::NoField
            )
    }

    /// Yields `FocusOut` once lease `id` is no longer held.
    pub(super) fn loss(&self, id: u64) -> BoxStream<'static, FocusEvent> {
        let mut rx = self.lease.subscribe();
        stream::once(async move {
            drop(rx.wait_for(|l| !l.held_by(id)).await);
            FocusEvent::FocusOut
        })
        .boxed()
    }

    pub(super) fn set_content_type(&self, content_type: ContentType) {
        self.lease.send_if_modified(|lease| {
            lease.content_type = content_type;
            false
        });
    }

    pub(super) fn content_type(&self) -> ContentType {
        self.lease.borrow().content_type
    }

    /// Whether preedit may carry the WHOLE hint to the focused field.
    pub(super) fn preedit_hint(&self) -> bool {
        self.lease
            .borrow()
            .client()
            .is_some_and(|c| c != SHELL_CLIENT && !c.is_empty())
    }

    /// The most UTF-16 units one commit to the focused field may carry.
    pub(super) fn commit_limit(&self) -> Option<usize> {
        (self.lease.borrow().client() == Some(XIM_CLIENT)).then_some(XIM_COMMIT_UNITS)
    }
}

/// What [`IbusInjector::activation`] hands out: it marks whatever lease is
/// current, the one being acquired included.
pub(super) fn activation_for(state: &Arc<EngineState>) -> Activation {
    let state = Arc::clone(state);
    Activation::new(move || state.activated(None))
}

/// The `org.freedesktop.IBus.Engine` object the daemon drives. Most callbacks
/// are inert (commit-only MVP); focus and content type are relayed to the
/// injector. Not spawned per call, so focus calls apply in the order the daemon
/// sent them.
pub(super) struct EngineObject {
    pub(super) state: Arc<EngineState>,
}

#[zbus::interface(name = "org.freedesktop.IBus.Engine", spawn = false)]
impl EngineObject {
    pub(super) fn focus_in(&self) {
        myna_core::dbg_log!("inject", "IBus FocusIn received");
        self.state.focus(FocusChange::In(None));
    }

    #[zbus(name = "FocusInId")]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "matches org.freedesktop.IBus.Engine D-Bus signature"
    )]
    pub(super) fn focus_in_id(&self, object_path: String, client: String) {
        myna_core::dbg_log!("inject", "IBus FocusInId {object_path} ({client})");
        self.state.focus(FocusChange::In(Some(Context {
            path: &object_path,
            client: &client,
        })));
    }

    pub(super) fn focus_out(&self) {
        myna_core::dbg_log!("inject", "IBus FocusOut received");
        self.state.focus(FocusChange::Out(None));
    }

    #[zbus(name = "FocusOutId")]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "matches org.freedesktop.IBus.Engine D-Bus signature"
    )]
    pub(super) fn focus_out_id(&self, object_path: String) {
        myna_core::dbg_log!("inject", "IBus FocusOutId {object_path}");
        self.state.focus(FocusChange::Out(Some(&object_path)));
    }

    /// Read-only, as in `ibus-engine-simple`: asks the daemon to name the input
    /// context in `FocusInId`/`FocusOutId`.
    #[zbus(property(emits_changed_signal = "const"))]
    #[expect(clippy::unused_self, reason = "zbus interface property requires &self")]
    pub(super) fn focus_id(&self) -> bool {
        true
    }

    /// Read-only. True makes the daemon ask the field for its surrounding
    /// text on every focus, which separates one dictation from the text
    /// already before the cursor. The daemon re-sends the first focus as
    /// `FocusInId` only once it has read this.
    #[zbus(property(emits_changed_signal = "const"))]
    #[expect(clippy::unused_self, reason = "zbus interface property requires &self")]
    pub(super) fn active_surrounding_text(&self) -> bool {
        true
    }

    /// The field's text around the cursor. Only the character before the
    /// cursor (or the selection the next commit replaces) is kept, and the
    /// text is never logged.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "matches org.freedesktop.IBus.Engine D-Bus signature"
    )]
    pub(super) fn set_surrounding_text(&self, text: OwnedValue, cursor_pos: u32, anchor_pos: u32) {
        let before = char_before(&text, cursor_pos.min(anchor_pos));
        self.state.surrounding(before);
    }

    /// Write-only, as in `ibus-engine-simple`: the daemon only ever
    /// `Properties.Set`s it, and discards the error. Metadata only, so safe to
    /// debug-log.
    #[zbus(property)]
    pub(super) fn set_content_type(&self, value: (u32, u32)) {
        let content_type = ContentType {
            purpose: value.0,
            hints: value.1,
        };
        myna_core::dbg_log!(
            "inject",
            "IBus ContentType: {content_type:?}{}",
            if content_type.is_secure() {
                " (SECURE)"
            } else {
                ""
            }
        );
        self.state.set_content_type(content_type);
    }

    /// Keys pass straight through — we synthesize no input (commit-only, FR-015).
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn process_key_event(&self, keyval: u32, keycode: u32, state: u32) -> bool {
        let _ = (keyval, keycode, state);
        false
    }

    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn set_capabilities(&self, caps: u32) {
        let _ = caps;
    }
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn set_cursor_location(&self, x: i32, y: i32, w: i32, h: i32) {
        let _ = (x, y, w, h);
    }
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn property_activate(&self, name: String, state: u32) {
        drop((name, state));
    }
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn enable(&self) {}
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn disable(&self) {}
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn reset(&self) {}
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn page_up(&self) {}
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn page_down(&self) {}
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn cursor_up(&self) {}
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn cursor_down(&self) {}
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn candidate_clicked(&self, index: u32, button: u32, state: u32) {
        let _ = (index, button, state);
    }
}

/// The `org.freedesktop.IBus.Factory` object: the daemon calls `CreateEngine`
/// when our engine is activated; we return the path of the pre-served engine.
pub(super) struct FactoryObject;

#[zbus::interface(name = "org.freedesktop.IBus.Factory")]
impl FactoryObject {
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn create_engine(&self, name: String) -> zbus::zvariant::OwnedObjectPath {
        drop(name);
        zbus::zvariant::ObjectPath::from_static_str_unchecked(ENGINE_PATH).into()
    }
}

// ── The injector ────────────────────────────────────────────────────────────
