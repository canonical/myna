//! The HUD as the clipboard's owner on X11 sessions.
//!
//! The confined daemon cannot own a selection, so it publishes a request id
//! (`ClipboardRequest`) and the status surface process, which already runs
//! in the session with the `x11` plug, fetches the text with
//! `TakeClipboard(id)`, owns CLIPBOARD and answers `ClipboardOwned(id, ok)`.
//! On GNOME the shell extension does this instead, so the HUD stands down
//! there. Under Xwayland (Plasma) the compositor bridges the selection.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use myna_platform::clipboard::{Clipboard, ClipboardError};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

/// Dictations are a few sentences; anything near this is not one, and
/// serving it would need INCR.
const MAX_BYTES: usize = 1 << 20;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        UTF8_STRING,
        STRING,
        TEXT,
        TEXT_PLAIN: b"text/plain",
        TEXT_PLAIN_UTF8: b"text/plain;charset=utf-8",
    }
}

/// How a requested target is answered.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Targets,
    Utf8,
    Latin1,
    Refuse,
}

fn answer(target: Atom, atoms: &Atoms) -> Answer {
    match target {
        t if t == atoms.TARGETS => Answer::Targets,
        t if [
            atoms.UTF8_STRING,
            atoms.TEXT,
            atoms.TEXT_PLAIN,
            atoms.TEXT_PLAIN_UTF8,
        ]
        .contains(&t) =>
        {
            Answer::Utf8
        }
        t if t == atoms.STRING => Answer::Latin1,
        _ => Answer::Refuse,
    }
}

/// STRING is Latin-1; what it cannot hold becomes `?`.
fn latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

/// Owns CLIPBOARD on a connection of its own, serving the text until
/// another client takes the selection.
#[derive(Debug)]
pub struct X11Clipboard {
    conn: Arc<RustConnection>,
    window: Window,
    atoms: Atoms,
    held: Arc<Mutex<Option<String>>>,
}

impl X11Clipboard {
    /// Connect to `display`, or `$DISPLAY` when none is named.
    pub fn connect(display: Option<&str>) -> Result<Self, ClipboardError> {
        let unavailable = |e: &dyn std::fmt::Display| ClipboardError::Unavailable(e.to_string());
        let (conn, screen) = RustConnection::connect(display).map_err(|e| unavailable(&e))?;
        let conn = Arc::new(conn);
        let window = conn.generate_id().map_err(|e| unavailable(&e))?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .ok_or_else(|| unavailable(&"X11 screen index out of range"))?
            .root;
        conn.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )
        .map_err(|e| unavailable(&e))?;
        let atoms = Atoms::new(&*conn)
            .map_err(|e| unavailable(&e))?
            .reply()
            .map_err(|e| unavailable(&e))?;
        conn.flush().map_err(|e| unavailable(&e))?;
        let held = Arc::new(Mutex::new(None));
        let serving = (Arc::clone(&conn), Arc::clone(&held));
        std::thread::Builder::new()
            .name("myna-hud-clipboard".into())
            .spawn(move || serve(&serving.0, &atoms, &serving.1))
            .map_err(|e| unavailable(&e))?;
        Ok(Self {
            conn,
            window,
            atoms,
            held,
        })
    }

    /// Own CLIPBOARD with `text`, once the server says it is ours.
    pub fn set(&self, text: &str) -> Result<(), ClipboardError> {
        if text.trim().is_empty() {
            return Ok(());
        }
        if text.len() > MAX_BYTES {
            return Err(ClipboardError::Refused("the text is too long".into()));
        }
        let gone = |e: &dyn std::fmt::Display| ClipboardError::Unavailable(e.to_string());
        *self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text.to_owned());
        self.conn
            .set_selection_owner(self.window, self.atoms.CLIPBOARD, CURRENT_TIME)
            .map_err(|e| gone(&e))?;
        let owner = self
            .conn
            .get_selection_owner(self.atoms.CLIPBOARD)
            .map_err(|e| gone(&e))?
            .reply()
            .map_err(|e| gone(&e))?
            .owner;
        if owner != self.window {
            return Err(ClipboardError::Refused("the server did not give it".into()));
        }
        Ok(())
    }
}

/// An [`X11Clipboard`] made when first needed and made again when its X
/// connection is gone (Xwayland or the X server restarted), so one dead
/// connection does not fail every copy until the HUD restarts.
pub struct Owner<F> {
    connect: F,
    live: Option<X11Clipboard>,
}

impl<F> std::fmt::Debug for Owner<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Owner")
            .field("live", &self.live)
            .finish_non_exhaustive()
    }
}

impl<F: FnMut() -> Result<X11Clipboard, ClipboardError>> Owner<F> {
    pub fn new(connect: F) -> Self {
        Self {
            connect,
            live: None,
        }
    }

    /// Own CLIPBOARD with `text`, on a new connection once when the old one
    /// is gone.
    pub fn set(&mut self, text: &str) -> Result<(), ClipboardError> {
        if let Some(live) = &self.live {
            match live.set(text) {
                Err(ClipboardError::Unavailable(_)) => self.live = None,
                done => return done,
            }
        }
        let made = (self.connect)()?;
        let done = made.set(text);
        if !matches!(done, Err(ClipboardError::Unavailable(_))) {
            self.live = Some(made);
        }
        done
    }
}

#[async_trait]
impl Clipboard for X11Clipboard {
    async fn set_text(&self, text: &str) -> Result<(), ClipboardError> {
        self.set(text)
    }
}

/// Answer requests for the selection and forget the text when it is lost.
fn serve(conn: &RustConnection, atoms: &Atoms, held: &Mutex<Option<String>>) {
    while let Ok(event) = conn.wait_for_event() {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "only SelectionClear and SelectionRequest are handled"
        )]
        match event {
            Event::SelectionClear(clear) if clear.selection == atoms.CLIPBOARD => {
                *held
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            Event::SelectionRequest(request) => {
                let property = if request.property == NONE {
                    request.target
                } else {
                    request.property
                };
                let text = held
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let sent = match (request.selection == atoms.CLIPBOARD, text) {
                    (true, Some(text)) => reply(conn, atoms, &request, property, &text),
                    _ => false,
                };
                let notify = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: request.time,
                    requestor: request.requestor,
                    selection: request.selection,
                    target: request.target,
                    property: if sent { property } else { NONE },
                };
                drop(conn.send_event(false, request.requestor, EventMask::NO_EVENT, notify));
                if let Err(err) = conn.flush() {
                    myna_core::dbg_log!("hud", "X11 clipboard flush failed: {err}");
                }
            }
            _ => {}
        }
    }
}

/// Write the answer for `request` to `property` of its requestor.
fn reply(
    conn: &RustConnection,
    atoms: &Atoms,
    request: &x11rb::protocol::xproto::SelectionRequestEvent,
    property: Atom,
    text: &str,
) -> bool {
    let (window, mode) = (request.requestor, PropMode::REPLACE);
    let written = match answer(request.target, atoms) {
        Answer::Targets => conn.change_property32(
            mode,
            window,
            property,
            AtomEnum::ATOM,
            &[
                atoms.TARGETS,
                atoms.UTF8_STRING,
                atoms.TEXT_PLAIN_UTF8,
                atoms.TEXT_PLAIN,
                atoms.TEXT,
                atoms.STRING,
            ],
        ),
        Answer::Utf8 => {
            conn.change_property8(mode, window, property, atoms.UTF8_STRING, text.as_bytes())
        }
        Answer::Latin1 => {
            conn.change_property8(mode, window, property, atoms.STRING, &latin1(text))
        }
        Answer::Refuse => return false,
    };
    written.is_ok()
}

/// What the HUD does with the daemon's clipboard requests.
pub mod hosted {
    use super::{Owner, X11Clipboard};
    use futures_util::StreamExt;
    use zbus::{Connection, fdo::PropertiesProxy};

    use crate::dbus_consumer::{BUS_NAME, OBJECT_PATH};

    /// Whether this process owns the clipboard: not on GNOME, where the
    /// shell extension does, and not without an X display.
    pub fn owns(profile: myna_platform::Profile) -> bool {
        profile != myna_platform::Profile::Gnome && std::env::var_os("DISPLAY").is_some()
    }

    /// Serve requests on a thread of its own, for the life of the process.
    pub fn spawn() {
        if let Err(e) = std::thread::Builder::new()
            .name("myna-hud-clipboard-bus".into())
            .spawn(|| {
                if let Err(e) = zbus::block_on(run()) {
                    myna_core::info_log!("hud-clipboard", "clipboard requests stopped: {e}");
                }
            })
        {
            myna_core::info_log!("hud-clipboard", "failed to spawn clipboard thread: {e}");
        }
    }

    async fn run() -> zbus::Result<()> {
        let connection = Connection::session().await?;
        let properties = PropertiesProxy::builder(&connection)
            .destination(BUS_NAME)
            .path(OBJECT_PATH)
            .build()
            .await?;
        let daemon = zbus::Proxy::new(
            &connection,
            BUS_NAME,
            OBJECT_PATH,
            "com.canonical.Myna.Dictation",
        )
        .await?;
        // Connected at the first request: Xwayland starts on demand.
        let mut owner = Owner::new(|| X11Clipboard::connect(None));
        let mut changes = properties.receive_properties_changed().await?;
        while let Some(change) = changes.next().await {
            let Ok(args) = change.args() else { continue };
            let Some(id) = args
                .changed_properties()
                .get("ClipboardRequest")
                .and_then(|v| <&str>::try_from(v).ok())
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
            else {
                continue;
            };
            let Ok(text) = daemon
                .call::<_, _, String>("TakeClipboard", &(id.as_str(),))
                .await
            else {
                continue; // another owner took it first
            };
            let result = owner.set(&text);
            if let Err(e) = &result {
                myna_core::info_log!("hud-clipboard", "{e}");
            }
            drop(
                daemon
                    .call::<_, _, ()>("ClipboardOwned", &(id.as_str(), result.is_ok()))
                    .await,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_loses_what_latin1_cannot_hold() {
        assert_eq!(latin1("caf\u{e9} \u{1f600}"), b"caf\xe9 ?");
    }

    #[test]
    fn an_owner_with_no_connection_yet_says_so_in_a_log() {
        let owner = Owner::new(|| Err(ClipboardError::Unavailable("none".into())));
        let said = format!("{owner:?}");
        assert!(said.starts_with("Owner {"), "{said}");
        assert!(said.contains("live: None"), "{said}");
    }
}
