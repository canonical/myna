//! Escape, held for the daemon while a dictation is being processed.
//!
//! The daemon decides what a press means; this process only holds the key
//! while [`Activity::wants_escape`] says a session needs it, and reports each
//! press with `Escape()`. GNOME's shell extension does the same for the
//! desktop (this process stands down there), and Wayland desktops that give
//! a client no way to take a key get [`NoSessionKeys`]; Plasma's Wayland
//! session has kglobalacceld for it.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk4::{gio, glib};
use myna_core::activity::Activity;
use myna_platform::session_keys::{
    GrabError, Key, NoSessionKeys, SessionKeys, SessionKeysCapabilities,
};
use myna_platform::{Profile, SessionKind, Subscription};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, ModMask,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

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

/// Takes keys through kglobalacceld, the global shortcut service of Plasma
/// (and Plasma's Wayland session, where no client may grab a key itself).
/// Escape is registered as an action of a component of Myna's own for as
/// long as the grab lasts, and unregistered with it, which gives the key
/// back at once.
#[derive(Debug, Default)]
pub struct KdeSessionKeys;

const KDE_SERVICE: &str = "org.kde.kglobalaccel";
const KDE_PATH: &str = "/kglobalaccel";
const KDE_INTERFACE: &str = "org.kde.KGlobalAccel";
const KDE_COMPONENT: &str = "myna-session-keys";
/// `Qt::Key_Escape`.
const QT_KEY_ESCAPE: i32 = 0x0100_0000;
/// `KGlobalAccel::SetPresent`: the shortcut is the action's active one.
const SET_PRESENT: u32 = 2;

fn kde_id() -> Vec<String> {
    [KDE_COMPONENT, "skip", "Myna", "Skip the step"]
        .map(str::to_owned)
        .to_vec()
}

fn kde_call(
    conn: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<&glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    conn.call_sync(
        Some(KDE_SERVICE),
        path,
        interface,
        method,
        args,
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    )
}

impl KdeSessionKeys {
    /// A HUD killed while it held Escape leaves it with kglobalacceld, which
    /// keeps a dead holder's key: the next HUD gives it back at its start.
    fn give_back_a_dead_holders_key() {
        if !Self::reachable() {
            return;
        }
        let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return;
        };
        let id = glib::Variant::from((kde_id(),));
        // Registering first makes the call valid for a component that is gone.
        drop(kde_call(
            &conn,
            KDE_PATH,
            KDE_INTERFACE,
            "doRegister",
            Some(&id),
        ));
        drop(kde_call(
            &conn,
            KDE_PATH,
            KDE_INTERFACE,
            "unRegister",
            Some(&id),
        ));
    }

    /// Whether kglobalacceld answers this process: a confined process the
    /// bus policy keeps from it, or a desktop without it, cannot hold a key.
    fn reachable() -> bool {
        static REACHABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *REACHABLE.get_or_init(|| {
            gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
                .and_then(|conn| kde_call(&conn, KDE_PATH, KDE_INTERFACE, "allComponents", None))
                .is_ok()
        })
    }
}

impl SessionKeys for KdeSessionKeys {
    fn capabilities(&self) -> SessionKeysCapabilities {
        SessionKeysCapabilities {
            grab: Self::reachable(),
        }
    }

    fn grab(
        &self,
        key: Key,
        on_press: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Subscription, GrabError> {
        let Key::Escape = key;
        let unavailable = |e: &dyn std::fmt::Display| GrabError::Unavailable(e.to_string());
        let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(|e| unavailable(&e))?;
        let id = glib::Variant::from((kde_id(),));
        kde_call(&conn, KDE_PATH, KDE_INTERFACE, "doRegister", Some(&id))
            .map_err(|e| unavailable(&e))?;
        let give_back = {
            let (conn, id) = (conn.clone(), id.clone());
            move || {
                if let Err(e) = kde_call(&conn, KDE_PATH, KDE_INTERFACE, "unRegister", Some(&id)) {
                    myna_core::info_log!("hud-keys", "kglobalaccel unRegister: {e}");
                }
            }
        };
        let keys = glib::Variant::from((kde_id(), vec![QT_KEY_ESCAPE], SET_PRESENT));
        let took = kde_call(&conn, KDE_PATH, KDE_INTERFACE, "setShortcut", Some(&keys))
            .ok()
            .and_then(|reply| reply.get::<(Vec<i32>,)>())
            .is_some_and(|(held,)| held == [QT_KEY_ESCAPE]);
        if !took {
            give_back();
            return Err(GrabError::Refused(
                "kglobalacceld did not give Escape".into(),
            ));
        }
        let component = kde_call(
            &conn,
            KDE_PATH,
            KDE_INTERFACE,
            "getComponent",
            Some(&glib::Variant::from((KDE_COMPONENT,))),
        )
        .ok()
        .and_then(|reply| reply.get::<(glib::variant::ObjectPath,)>())
        .map(|(path,)| path);
        let Some(component) = component else {
            give_back();
            return Err(unavailable(&"kglobalacceld has no component for Escape"));
        };
        // One signal per physical press: the service does not repeat a held
        // key, and the release is a signal of its own.
        let signal = conn.subscribe_to_signal(
            Some(KDE_SERVICE),
            Some("org.kde.kglobalaccel.Component"),
            Some("globalShortcutPressed"),
            Some(component.as_str()),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| on_press(),
        );
        Ok(Subscription::new(move || {
            drop(signal);
            give_back();
        }))
    }
}

/// The backend this session can have: the X server's where the session is
/// X11 and no shell extension holds keys for it, none anywhere else.
pub fn for_session(profile: Profile, kind: SessionKind) -> Box<dyn SessionKeys> {
    if profile != Profile::Gnome && kind == SessionKind::X11 {
        Box::new(X11SessionKeys::new(None))
    } else if profile == Profile::Kde && kind == SessionKind::Wayland {
        KdeSessionKeys::give_back_a_dead_holders_key();
        Box::new(KdeSessionKeys)
    } else {
        Box::new(NoSessionKeys)
    }
}

/// Holds Escape for exactly as long as the daemon's activity wants it.
pub struct Escape {
    keys: Box<dyn SessionKeys>,
    held: RefCell<Option<Subscription>>,
    on_press: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for Escape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Escape").finish_non_exhaustive()
    }
}

impl Escape {
    pub fn new(keys: Box<dyn SessionKeys>, on_press: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            keys,
            held: RefCell::new(None),
            on_press,
        }
    }

    /// Whether the pill may say "Esc to skip": the key is ours to take, or
    /// the shell extension takes it.
    pub fn can_hint(&self, profile: Profile) -> bool {
        profile == Profile::Gnome || self.keys.capabilities().grab
    }

    /// Give the key back now, as the process ends: kglobalacceld keeps a
    /// dead holder's key, so it must not be left to the exit.
    pub fn release(&self) {
        self.held.borrow_mut().take();
    }

    /// The daemon's activity changed: take Escape for a session that needs
    /// it, give it back when the session is over.
    pub fn follow(&self, activity: Option<&Activity>) {
        let wanted = activity.is_some_and(Activity::wants_escape);
        let mut held = self.held.borrow_mut();
        match (wanted, held.is_some()) {
            (true, false) if self.keys.capabilities().grab => {
                let press = Arc::clone(&self.on_press);
                match self.keys.grab(Key::Escape, Box::new(move || press())) {
                    Ok(grab) => *held = Some(grab),
                    Err(e) => myna_core::info_log!("hud-keys", "Escape not taken: {e}"),
                }
            }
            (false, true) => *held = None,
            _ => {}
        }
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
    use myna_core::activity::Kind;
    use std::cell::Cell;
    use std::rc::Rc;

    struct Counting {
        grabs: Rc<Cell<usize>>,
        drops: Rc<Cell<usize>>,
        can: bool,
    }

    impl SessionKeys for Counting {
        fn capabilities(&self) -> SessionKeysCapabilities {
            SessionKeysCapabilities { grab: self.can }
        }

        fn grab(&self, _: Key, _: Box<dyn Fn() + Send + Sync>) -> Result<Subscription, GrabError> {
            self.grabs.set(self.grabs.get() + 1);
            let drops = Rc::clone(&self.drops);
            Ok(Subscription::new(move || drops.set(drops.get() + 1)))
        }
    }

    fn escape(can: bool) -> (Escape, Rc<Cell<usize>>, Rc<Cell<usize>>) {
        let (grabs, drops) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let keys = Counting {
            grabs: Rc::clone(&grabs),
            drops: Rc::clone(&drops),
            can,
        };
        (Escape::new(Box::new(keys), Arc::new(|| {})), grabs, drops)
    }

    fn doing(kind: Kind) -> Activity {
        Activity {
            kind,
            ..Default::default()
        }
    }

    #[test]
    fn escape_is_held_from_the_microphone_closing_until_nothing_runs() {
        let (escape, grabs, drops) = escape(true);
        escape.follow(Some(&doing(Kind::Listening)));
        assert_eq!(grabs.get(), 0, "the user is still talking");
        escape.follow(Some(&doing(Kind::Transcribing)));
        escape.follow(Some(&doing(Kind::Step)));
        escape.follow(Some(&doing(Kind::Delivering)));
        assert_eq!(
            (grabs.get(), drops.get()),
            (1, 0),
            "one grab for the whole run"
        );
        escape.follow(None);
        assert_eq!((grabs.get(), drops.get()), (1, 1));
        escape.follow(None);
        assert_eq!(drops.get(), 1, "given back once");
    }

    #[test]
    fn release_gives_the_key_back_as_the_process_ends() {
        let (escape, grabs, drops) = escape(true);
        escape.follow(Some(&doing(Kind::Step)));
        escape.release();
        assert_eq!((grabs.get(), drops.get()), (1, 1));
        escape.release();
        assert_eq!(drops.get(), 1, "given back once");
    }

    #[test]
    fn a_session_that_goes_back_to_listening_gives_it_back() {
        let (escape, grabs, drops) = escape(true);
        escape.follow(Some(&doing(Kind::Step)));
        escape.follow(Some(&doing(Kind::Listening)));
        assert_eq!((grabs.get(), drops.get()), (1, 1));
    }

    #[test]
    fn a_backend_that_cannot_grab_is_never_asked() {
        let (escape, grabs, _) = escape(false);
        escape.follow(Some(&doing(Kind::Step)));
        assert_eq!(grabs.get(), 0);
        assert!(!escape.can_hint(Profile::Xfce));
        assert!(escape.can_hint(Profile::Gnome), "the extension holds it");
    }

    #[test]
    fn only_a_plain_x11_session_takes_keys_itself() {
        let can = |p, k| for_session(p, k).capabilities().grab;
        assert!(can(Profile::Xfce, SessionKind::X11));
        assert!(!can(Profile::Gnome, SessionKind::X11), "the extension does");
        assert!(!can(Profile::Xfce, SessionKind::Wayland));
    }
}
