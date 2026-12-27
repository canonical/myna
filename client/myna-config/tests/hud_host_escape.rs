//! The host's hold on Escape, against stand-ins for kglobalacceld and the
//! daemon on a private bus. One test in this binary: it points the process
//! at that bus.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::used_underscore_binding,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::indexing_slicing,
    reason = "integration test; the zbus interface fixes the signatures"
)]

use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gio::glib;
use myna_config::hud_host::escape::Hold;
use myna_platform::session::{Desktop, Session, SessionKind};
use zbus::zvariant::{OwnedObjectPath, Value};

#[derive(Clone, Default)]
struct Accel {
    calls: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.kde.KGlobalAccel")]
impl Accel {
    #[zbus(name = "allComponents")]
    fn all_components(&self) -> Vec<OwnedObjectPath> {
        Vec::new()
    }

    #[zbus(name = "doRegister")]
    fn do_register(&self, id: Vec<String>) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("doRegister {}", id[0]));
    }

    #[zbus(name = "setShortcut")]
    fn set_shortcut(&self, id: Vec<String>, keys: Vec<i32>, _flags: u32) -> Vec<i32> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("setShortcut {}", id[0]));
        keys
    }

    #[zbus(name = "getComponent")]
    fn get_component(&self, name: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(format!("/component/{}", name.replace('-', "_"))).unwrap()
    }

    #[zbus(name = "unRegister")]
    fn un_register(&self, id: Vec<String>) -> bool {
        self.calls
            .lock()
            .unwrap()
            .push(format!("unRegister {}", id[0]));
        true
    }
}

/// The daemon's end: an `Activity` to read and an `Escape()` to count.
struct Daemon {
    activity: Arc<Mutex<String>>,
    escapes: Arc<AtomicUsize>,
}

#[zbus::interface(name = "com.canonical.Myna.Dictation")]
impl Daemon {
    #[zbus(property, name = "Activity")]
    fn activity(&self) -> String {
        self.activity.lock().unwrap().clone()
    }

    #[zbus(name = "Escape")]
    fn escape(&self) {
        self.escapes.fetch_add(1, Ordering::SeqCst);
    }
}

fn pump(what: &str, mut done: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn spawn_bus() -> (Child, String) {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("needs dbus-daemon");
    let mut address = String::new();
    std::io::BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (daemon, address.trim().to_owned())
}

fn serve<I: zbus::object_server::Interface>(
    address: &str,
    name: &str,
    path: &str,
    interface: I,
) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(address)
        .unwrap()
        .name(name.to_owned())
        .unwrap()
        .serve_at(path.to_owned(), interface)
        .unwrap()
        .build()
        .unwrap()
}

const STEP: &str =
    r#"{"kind":"step","text":"Ask AI","since_ms":0,"show_after_s":0,"skippable":true}"#;

#[test]
fn the_host_holds_escape_while_the_daemon_has_a_step_and_reports_each_press() {
    let (mut bus, address) = spawn_bus();
    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: the only test in this binary, before any thread reads the environment.
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address);
    }
    let accel = Accel::default();
    let kglobalaccel = serve(
        &address,
        "org.kde.kglobalaccel",
        "/kglobalaccel",
        accel.clone(),
    );
    let activity = Arc::new(Mutex::new(STEP.to_owned()));
    let escapes = Arc::new(AtomicUsize::new(0));
    let daemon = serve(
        &address,
        "com.canonical.Myna.Dictation",
        "/com/canonical/Myna/Dictation",
        Daemon {
            activity: Arc::clone(&activity),
            escapes: Arc::clone(&escapes),
        },
    );
    let say = |json: &str| {
        daemon
            .emit_signal(
                None::<&str>,
                "/com/canonical/Myna/Dictation",
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(
                    "com.canonical.Myna.Dictation",
                    std::collections::HashMap::from([("Activity", Value::from(json))]),
                    Vec::<&str>::new(),
                ),
            )
            .unwrap();
    };
    let calls = || accel.calls.lock().unwrap().clone();
    let press = || {
        kglobalaccel
            .emit_signal(
                None::<&str>,
                "/component/myna_session_keys",
                "org.kde.kglobalaccel.Component",
                "globalShortcutPressed",
                &("myna-session-keys", "skip", 0_i64),
            )
            .unwrap();
    };

    let gnome = Session {
        kind: SessionKind::Wayland,
        desktop: Desktop::Gnome,
    };
    assert!(
        Hold::for_session(&gnome).is_none(),
        "the shell holds it there"
    );
    let plasma = Session {
        kind: SessionKind::Wayland,
        desktop: Desktop::Kde,
    };
    let hold = Hold::for_session(&plasma).expect("Plasma Wayland with kglobalacceld");
    assert_eq!(
        calls(),
        [
            "doRegister myna-session-keys",
            "unRegister myna-session-keys"
        ],
        "a dead holder's key is cleared at the start"
    );

    // The step already running when the daemon appears is read, not awaited.
    let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    hold.follow(&conn);
    pump("Escape is taken for the running step", || {
        calls().iter().any(|c| c.starts_with("setShortcut"))
    });
    press();
    pump("the press reaches the daemon", || {
        escapes.load(Ordering::SeqCst) == 1
    });

    say("");
    pump("Escape is given back when the step ends", || {
        calls().last().is_some_and(|c| c.starts_with("unRegister"))
    });
    let before = calls().len();
    say("not json");
    say(STEP);
    pump("a later step takes it again", || {
        calls()[before..]
            .iter()
            .any(|c| c.starts_with("setShortcut"))
    });

    hold.forget();
    pump("the daemon going away gives it back", || {
        calls().last().is_some_and(|c| c.starts_with("unRegister"))
    });
    hold.release();

    drop(bus.kill());
    drop(bus.wait());
}
