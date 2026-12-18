//! `IBus` D-Bus engine/factory objects and the engine's state.

use std::sync::{Arc, Mutex};

use zbus::zvariant::OwnedValue;

use crate::inject::field::FieldState;
use crate::inject::lease::{ContentType, Context, FocusChange, Retired};

use super::quirks::{SHELL_CLIENT, XIM_CLIENT, XIM_COMMIT_UNITS};
use super::{ENGINE_NAME, ENGINE_PATH, char_before};

/// The engine's state: the field the daemon's calls describe, and the engine
/// ours displaced.
pub(super) struct EngineState {
    field: Arc<FieldState>,
    /// The input method our activation displaced, held until some release
    /// hands it back. It is the connection's, not one utterance's: a target
    /// that supersedes another finds `myna-stt` global and must not take that
    /// for the user's engine.
    displaced: Mutex<Option<String>>,
}

impl std::ops::Deref for EngineState {
    type Target = Arc<FieldState>;

    fn deref(&self) -> &Self::Target {
        &self.field
    }
}

impl EngineState {
    pub(super) fn new() -> Self {
        Self {
            field: Arc::new(FieldState::new()),
            displaced: Mutex::new(None),
        }
    }

    /// Another engine is global while lease `id` writes: on GNOME, the Shell
    /// re-applying its input source after `IBus` restarts, or the user picking
    /// another. The daemon tells our engine no more than a focus blip would,
    /// so this is found by asking it. The lease ends, and so does the restore
    /// the connection owed, which would undo that choice.
    pub(super) fn taken(&self, id: u64) {
        self.field.lost(id);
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
