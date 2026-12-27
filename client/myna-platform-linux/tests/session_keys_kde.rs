//! `KdeSessionKeys` against a stand-in kglobalacceld on a private bus.
//! One test in this binary: it points the process at that bus.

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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gio::glib;
use myna_platform::session_keys::{GrabError, Key, SessionKeys};
use myna_platform_linux::session_keys::KdeSessionKeys;
use zbus::zvariant::OwnedObjectPath;

#[derive(Clone, Default)]
struct Accel {
    calls: Arc<Mutex<Vec<String>>>,
    refuse: Arc<AtomicBool>,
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
            .push(format!("setShortcut {} {keys:?}", id[0]));
        if self.refuse.load(Ordering::SeqCst) {
            vec![0]
        } else {
            keys
        }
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

struct PrivateBus {
    daemon: Child,
    address: String,
}

impl PrivateBus {
    fn spawn() -> Self {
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
        Self {
            daemon,
            address: address.trim().to_owned(),
        }
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        drop(self.daemon.kill());
        drop(self.daemon.wait());
    }
}

/// Run the thread's main context until `done`.
fn pump(what: &str, mut done: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn calls(accel: &Accel) -> Vec<String> {
    accel.calls.lock().unwrap().clone()
}

#[test]
fn escape_is_held_through_kglobalacceld_and_given_back() {
    let bus = PrivateBus::spawn();
    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: the only test in this binary, before any thread reads the environment.
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address);
    }
    let accel = Accel::default();
    let service = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .name("org.kde.kglobalaccel")
        .unwrap()
        .serve_at("/kglobalaccel", accel.clone())
        .unwrap()
        .build()
        .unwrap();

    let keys = KdeSessionKeys;
    assert!(keys.capabilities().grab, "kglobalacceld answers");

    let presses = Arc::new(AtomicUsize::new(0));
    let hold = keys
        .grab(Key::Escape, {
            let presses = Arc::clone(&presses);
            Box::new(move || {
                presses.fetch_add(1, Ordering::SeqCst);
            })
        })
        .unwrap();
    assert_eq!(
        calls(&accel),
        [
            "doRegister myna-session-keys",
            "setShortcut myna-session-keys [16777216]"
        ]
    );

    let press = |path: &str| {
        service
            .emit_signal(
                None::<&str>,
                path,
                "org.kde.kglobalaccel.Component",
                "globalShortcutPressed",
                &("myna-session-keys", "skip", 0_i64),
            )
            .unwrap();
    };
    press("/component/myna_session_keys");
    pump("the press is heard", || presses.load(Ordering::SeqCst) == 1);
    press("/component/someone_else");
    press("/component/myna_session_keys");
    pump("the second press is heard", || {
        presses.load(Ordering::SeqCst) == 2
    });
    assert_eq!(
        presses.load(Ordering::SeqCst),
        2,
        "another component's key is not ours"
    );

    drop(hold);
    assert_eq!(
        calls(&accel).last().unwrap(),
        "unRegister myna-session-keys"
    );
    press("/component/myna_session_keys");
    pump("a moment passes", {
        let until = Instant::now() + Duration::from_millis(300);
        move || Instant::now() > until
    });
    assert_eq!(
        presses.load(Ordering::SeqCst),
        2,
        "no press after the key is given back"
    );

    accel.refuse.store(true, Ordering::SeqCst);
    let refused = keys.grab(Key::Escape, Box::new(|| {}));
    assert!(matches!(refused, Err(GrabError::Refused(_))));
    assert_eq!(
        calls(&accel).last().unwrap(),
        "unRegister myna-session-keys"
    );

    let before = calls(&accel).len();
    KdeSessionKeys::give_back_a_dead_holders_key();
    assert_eq!(
        calls(&accel)[before..],
        [
            "doRegister myna-session-keys",
            "unRegister myna-session-keys"
        ]
    );
}
