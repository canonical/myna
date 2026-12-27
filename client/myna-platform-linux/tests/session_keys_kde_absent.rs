//! `KdeSessionKeys` where nothing answers as kglobalacceld: a bus without
//! it, which is Plasma's absence and a confined process's view alike.

use std::io::BufRead;
use std::process::{Command, Stdio};

use myna_platform::session_keys::{GrabError, Key, SessionKeys};
use myna_platform_linux::session_keys::KdeSessionKeys;

#[test]
fn without_kglobalacceld_nothing_can_be_held() {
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
    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: the only test in this binary, before any thread reads the environment.
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address.trim());
    }

    let keys = KdeSessionKeys;
    assert!(!keys.capabilities().grab);
    assert!(matches!(
        keys.grab(Key::Escape, Box::new(|| {})),
        Err(GrabError::Unavailable(_))
    ));
    KdeSessionKeys::give_back_a_dead_holders_key();

    drop(daemon.kill());
    drop(daemon.wait());
}
