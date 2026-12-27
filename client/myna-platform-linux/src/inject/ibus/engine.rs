//! `IBus` D-Bus engine/factory objects and the engine's state.

use std::path::PathBuf;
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
    /// Where `displaced` is also kept, so a daemon that dies with our engine
    /// global (SIGKILL, an OOM kill) leaves its successor the engine to hand
    /// back: `IBus` keeps `myna-stt` global with nobody behind it, and the
    /// person's own layout is never restored.
    record: Option<PathBuf>,
    /// The last real engine the person had, kept beside `record`. Unlike it,
    /// nothing deletes it: a press that finds no engine of theirs global (ours
    /// left stale, or none) has this one to give back.
    last: Option<PathBuf>,
    /// The process the record is written for: a record whose process lives
    /// belongs to a daemon that still owns the engine, not to a dead one.
    owner: u32,
}

/// How long after its last real engine a dead daemon's record may be handed
/// back.
const LAST_ENGINE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(600);

/// A record: the pid that wrote it and the engine, `PID NAME`.
fn read_record(path: &std::path::Path) -> Option<(u32, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let (pid, name) = text.trim().split_once(' ')?;
    let name = name.trim();
    (!name.is_empty() && name != ENGINE_NAME).then_some(())?;
    Some((pid.parse().ok()?, name.to_owned()))
}

fn process_lives(pid: u32) -> bool {
    std::path::Path::new("/proc").join(pid.to_string()).exists()
}

/// The file `displaced` is kept in, in the session's runtime directory.
fn record_path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?;
    Some(PathBuf::from(dir).join("myna-ibus-displaced"))
}

impl std::ops::Deref for EngineState {
    type Target = Arc<FieldState>;

    fn deref(&self) -> &Self::Target {
        &self.field
    }
}

impl EngineState {
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self::with_record(None)
    }

    /// The state of a daemon: it keeps the displaced engine in the runtime
    /// directory, and starts with the one a dead predecessor left there.
    pub(super) fn persistent() -> Self {
        Self::with_record(record_path())
    }

    pub(super) fn with_record(record: Option<PathBuf>) -> Self {
        Self::with_owner(record, std::process::id())
    }

    pub(super) fn with_owner(record: Option<PathBuf>, owner: u32) -> Self {
        let left = record
            .as_ref()
            .and_then(|path| read_record(path))
            .filter(|(pid, _)| *pid != owner && !process_lives(*pid))
            .map(|(_, name)| name);
        let last = record.as_ref().map(|path| {
            let mut name = path.file_name().unwrap_or_default().to_owned();
            name.push("-last");
            path.with_file_name(name)
        });
        Self {
            field: Arc::new(FieldState::new()),
            displaced: Mutex::new(left),
            record,
            last,
            owner,
        }
    }

    /// Whether a dead predecessor left an engine to hand back.
    pub(super) fn owes_a_hand_back(&self) -> bool {
        self.displaced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// The engine a dead predecessor displaced and never handed back, taken
    /// once: for a daemon that finds `myna-stt` global as it starts.
    pub(super) fn left_behind(&self) -> Option<String> {
        self.displaced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// The engine `left_behind` named is back: end the predecessor's record.
    /// Only now, so a daemon killed between taking the engine and setting it
    /// leaves its successor the record again.
    pub(super) fn handed_back(&self) {
        if let Some(path) = &self.record {
            drop(std::fs::remove_file(path));
        }
    }

    /// Write the engine about to be displaced down before it is, so a daemon
    /// killed between the switch and its own bookkeeping leaves it too.
    pub(super) fn note(&self, current: Option<&str>) {
        if let Some(name) = current.filter(|n| !n.is_empty() && *n != ENGINE_NAME) {
            self.keep(name);
        }
    }

    /// Take the note back when the switch failed and nothing else is owed.
    pub(super) fn unnote(&self) {
        let owed = self
            .displaced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match owed {
            Some(name) => self.keep(&name),
            None => self.forget(),
        }
    }

    /// The last real engine a daemon that has since died had, if it is recent:
    /// what a restart after a crash may give back to a person whose engine
    /// `IBus` dropped. Never one this process wrote, nor one from another live
    /// daemon, nor an old one: the person may have left that layout since.
    pub(super) fn last_user_engine(&self) -> Option<String> {
        let path = self.last.as_ref()?;
        let age = std::fs::metadata(path)
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()?;
        let (pid, name) = read_record(path)?;
        (age <= LAST_ENGINE_LIFETIME && pid != self.owner && !process_lives(pid)).then_some(name)
    }

    /// Whether this process has displaced an engine itself since it started:
    /// what a predecessor left is then no longer for a hand-back to give
    /// away, because ours is global on purpose.
    pub(super) fn claimed_by_us(&self) -> bool {
        self.last
            .as_ref()
            .and_then(|path| read_record(path))
            .is_some_and(|(pid, _)| pid == self.owner)
    }

    fn keep(&self, name: &str) {
        if let Some(path) = &self.last {
            drop(std::fs::write(path, format!("{} {name}", self.owner)));
        }
        if let Some(path) = &self.record {
            drop(std::fs::write(path, format!("{} {name}", self.owner)));
        }
    }

    /// End this process's record; one written for another process is its own.
    fn forget(&self) {
        if let Some(path) = &self.record {
            if read_record(path).is_none_or(|(pid, _)| pid == self.owner) {
                drop(std::fs::remove_file(path));
            }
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
        self.forget();
    }

    /// Record the engine an activation displaces, `current` being what
    /// `GetGlobalEngine` named just before the switch. Ours means an earlier
    /// activation is still standing: what it displaced is what the user is
    /// owed, so it is kept. `myna-stt` is never something to restore.
    pub(super) fn displace(&self, current: Option<String>) {
        if let Some(name) = current.filter(|n| !n.is_empty() && n != ENGINE_NAME) {
            self.keep(&name);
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
        let name = retired
            .restores()
            .then(|| {
                self.displaced
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            })
            .flatten();
        if name.is_some() {
            self.forget();
        }
        name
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
#[expect(
    clippy::unused_self,
    reason = "zbus interface methods and properties take &self"
)]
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
    pub(super) fn focus_id(&self) -> bool {
        true
    }

    /// Read-only. True makes the daemon ask the field for its surrounding
    /// text on every focus, which separates one dictation from the text
    /// already before the cursor. The daemon re-sends the first focus as
    /// `FocusInId` only once it has read this.
    #[zbus(property(emits_changed_signal = "const"))]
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
    fn process_key_event(&self, keyval: u32, keycode: u32, state: u32) -> bool {
        let _ = (keyval, keycode, state);
        false
    }

    fn set_capabilities(&self, caps: u32) {
        let _ = caps;
    }
    fn set_cursor_location(&self, x: i32, y: i32, w: i32, h: i32) {
        let _ = (x, y, w, h);
    }
    fn property_activate(&self, name: String, state: u32) {
        drop((name, state));
    }
    fn enable(&self) {}
    fn disable(&self) {}
    fn reset(&self) {}
    fn page_up(&self) {}
    fn page_down(&self) {}
    fn cursor_up(&self) {}
    fn cursor_down(&self) {}
    fn candidate_clicked(&self, index: u32, button: u32, state: u32) {
        let _ = (index, button, state);
    }
}

/// The `org.freedesktop.IBus.Factory` object: the daemon calls `CreateEngine`
/// when our engine is activated; we return the path of the pre-served engine.
pub(super) struct FactoryObject;

#[zbus::interface(name = "org.freedesktop.IBus.Factory")]
#[expect(clippy::unused_self, reason = "zbus interface methods take &self")]
impl FactoryObject {
    fn create_engine(&self, name: String) -> zbus::zvariant::OwnedObjectPath {
        drop(name);
        zbus::zvariant::ObjectPath::from_static_str_unchecked(ENGINE_PATH).into()
    }
}

// ── The injector ────────────────────────────────────────────────────────────
