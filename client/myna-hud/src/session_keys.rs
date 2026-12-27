//! Escape, held for the daemon while a dictation is being processed.
//!
//! The daemon decides what a press means; this process only holds the key
//! while [`Activity::wants_escape`] says a session needs it, and reports each
//! press with `Escape()`. GNOME's shell extension does the same for the
//! desktop (this process stands down there), and Wayland desktops that give
//! a client no way to take a key get [`NoSessionKeys`]. Plasma's Wayland
//! session has kglobalacceld for it, which the snap's confinement keeps from
//! the HUD: `myna-hud-host` holds the key there and says so with
//! [`HOST_HOLDS_ESCAPE`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use myna_platform::session_keys::{
    GrabError, Key, NoSessionKeys, SessionKeys, SessionKeysCapabilities,
};
use myna_platform::{Profile, SessionKind, Subscription};
pub use myna_platform_linux::session_keys::Escape;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, ModMask,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

/// The variable with which `myna-hud-host` says that it holds Escape for
/// this HUD, so the pill may say how to skip a step.
pub const HOST_HOLDS_ESCAPE: &str = "MYNA_HUD_ESCAPE";

/// Whether the host that started this HUD holds Escape for it.
pub fn host_holds_escape() -> bool {
    std::env::var(HOST_HOLDS_ESCAPE).is_ok_and(|v| v == "host")
}

/// `XK_Escape`.
const KEYSYM_ESCAPE: u32 = 0xff1b;

/// Takes keys with `XGrabKey` on the root window of the X display.
#[derive(Debug)]
pub struct X11SessionKeys {
    display: Option<String>,
}

impl X11SessionKeys {
    /// `display` names the X server; none is the environment's.
    pub fn new(display: Option<&str>) -> Self {
        Self {
            display: display.map(str::to_owned),
        }
    }
}

fn keycode_of(conn: &RustConnection, keysym: u32) -> Option<u8> {
    let setup = conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let map = conn
        .get_keyboard_mapping(min, max - min + 1)
        .ok()?
        .reply()
        .ok()?;
    let per = usize::from(map.keysyms_per_keycode);
    map.keysyms
        .chunks(per)
        .position(|syms| syms.contains(&keysym))
        .and_then(|i| u8::try_from(i).ok())
        .map(|i| min + i)
}

impl SessionKeys for X11SessionKeys {
    fn capabilities(&self) -> SessionKeysCapabilities {
        SessionKeysCapabilities { grab: true }
    }

    fn grab(
        &self,
        key: Key,
        on_press: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Subscription, GrabError> {
        let Key::Escape = key;
        let unavailable = |e: &dyn std::fmt::Display| GrabError::Unavailable(e.to_string());
        let (conn, screen) =
            RustConnection::connect(self.display.as_deref()).map_err(|e| unavailable(&e))?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .ok_or_else(|| unavailable(&"X11 screen index out of range"))?
            .root;
        let keycode = keycode_of(&conn, KEYSYM_ESCAPE)
            .ok_or_else(|| unavailable(&"the keyboard has no Escape"))?;

        // A held key then repeats as presses with no release between, which
        // is what lets a repeat be told from a second press.
        if let Ok(cookie) = conn.xkb_use_extension(1, 0) {
            if cookie.reply().is_ok_and(|r| r.supported) {
                drop(conn.xkb_per_client_flags(
                    xkb::ID::USE_CORE_KBD.into(),
                    xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT,
                    xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT,
                    xkb::BoolCtrl::from(0u32),
                    xkb::BoolCtrl::from(0u32),
                    xkb::BoolCtrl::from(0u32),
                ));
            }
        }

        // Caps Lock and Num Lock must not hide the key from the grab.
        let lock = u16::from(ModMask::LOCK);
        let num = u16::from(ModMask::M2);
        for modifiers in [0, lock, num, lock | num] {
            conn.grab_key(
                true,
                root,
                modifiers.into(),
                keycode,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .map_err(|e| unavailable(&e))?
            .check()
            .map_err(|e| GrabError::Refused(e.to_string()))?;
        }

        // The reader thread wakes on a message to this window.
        let wake = conn.generate_id().map_err(|e| unavailable(&e))?;
        conn.create_window(
            0,
            wake,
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
        conn.flush().map_err(|e| unavailable(&e))?;

        let conn = Arc::new(conn);
        let stop = Arc::new(AtomicBool::new(false));
        let reader = std::thread::Builder::new()
            .name("myna-hud-escape".into())
            .spawn({
                let (conn, stop) = (Arc::clone(&conn), Arc::clone(&stop));
                move || {
                    let mut down = false;
                    while let Ok(event) = conn.wait_for_event() {
                        #[expect(
                            clippy::wildcard_enum_match_arm,
                            reason = "only KeyPress, KeyRelease, and ClientMessage are handled"
                        )]
                        match event {
                            Event::KeyPress(e) if e.detail == keycode => {
                                if !std::mem::replace(&mut down, true) {
                                    on_press();
                                }
                            }
                            Event::KeyRelease(e) if e.detail == keycode => down = false,
                            Event::ClientMessage(_) if stop.load(Ordering::SeqCst) => return,
                            _ => {}
                        }
                    }
                }
            })
            .map_err(|e| unavailable(&e))?;

        Ok(Subscription::new(move || {
            stop.store(true, Ordering::SeqCst);
            for modifiers in [0, lock, num, lock | num] {
                drop(conn.ungrab_key(keycode, root, modifiers.into()));
            }
            let message = ClientMessageEvent::new(32, wake, root, [0; 5]);
            drop(conn.send_event(false, wake, EventMask::NO_EVENT, message));
            if let Err(err) = conn.flush() {
                myna_core::dbg_log!("hud", "X11 session-keys flush failed: {err}");
            }
            if reader.join().is_err() {
                myna_core::dbg_log!("hud", "X11 session-keys reader thread panicked");
            }
        }))
    }
}

/// The backend this session can have: the X server's where the session is
/// X11 and no shell extension holds keys for it, none anywhere else.
pub fn for_session(profile: Profile, kind: SessionKind) -> Box<dyn SessionKeys> {
    if profile != Profile::Gnome && kind == SessionKind::X11 {
        Box::new(X11SessionKeys::new(None))
    } else {
        Box::new(NoSessionKeys)
    }
}

/// Report one press to the daemon. Called on the key's reader thread, which
/// is its own, over one connection kept for the process: two presses are a
/// double only if the daemon hears them within a few hundred milliseconds,
/// and a connection made per press was slower than that.
pub fn report_press() {
    static BUS: std::sync::OnceLock<Option<zbus::blocking::Connection>> =
        std::sync::OnceLock::new();
    let Some(connection) = BUS
        .get_or_init(|| zbus::blocking::Connection::session().ok())
        .as_ref()
    else {
        myna_core::info_log!("hud-keys", "no session bus for Escape");
        return;
    };
    let call = || -> zbus::Result<()> {
        let daemon = zbus::blocking::Proxy::new(
            connection,
            crate::dbus_consumer::BUS_NAME,
            crate::dbus_consumer::OBJECT_PATH,
            "com.canonical.Myna.Dictation",
        )?;
        daemon.call::<_, _, ()>("Escape", &())
    };
    if let Err(e) = call() {
        myna_core::info_log!("hud-keys", "Escape not reported: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_x11_session_takes_keys_itself() {
        let can = |p, k| for_session(p, k).capabilities().grab;
        assert!(can(Profile::Xfce, SessionKind::X11));
        assert!(!can(Profile::Gnome, SessionKind::X11), "the extension does");
        assert!(!can(Profile::Kde, SessionKind::Wayland), "the host does");
        assert!(!can(Profile::Xfce, SessionKind::Wayland));
    }
}
