//! The served session bus going away is detected, so the daemon can exit and
//! be restarted on the new one (the 2026-09-06 logout regression: GNOME's
//! `gnome-session-restart-dbus.service` replaces the user bus at logout, the
//! user service outlived it, and nothing on the new bus could find the
//! daemon).
//!
//! Needs a bus of its own to kill, so it spawns a private `dbus-daemon`
//! rather than joining the `MYNA_DBUS_TESTS` suite on a shared session. No
//! gate and no skip: `dbus-daemon` ships with the same package as the
//! `dbus-run-session` every other desktop suite runs under, and a case that
//! returned early because it could not find one would assert nothing and
//! report green.

#![expect(clippy::expect_used, reason = "integration test helpers")]
use std::io::BufRead;
use std::time::Duration;

use myna_desktop::dbus::serve::ZbusBus;

/// A session bus that exists only for this test binary.
///
/// Points `DBUS_SESSION_BUS_ADDRESS` at itself, which is what
/// `ZbusBus::serve` resolves against. Sound to set here because this is the
/// whole of the test binary and nothing has spawned a thread yet.
struct PrivateBus(std::process::Child);

impl PrivateBus {
    fn spawn() -> Self {
        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn a private dbus-daemon (install dbus-daemon, or run in the workshop)");
        let mut address = String::new();
        std::io::BufReader::new(child.stdout.take().expect("dbus-daemon stdout"))
            .read_line(&mut address)
            .expect("read the private bus address");
        let address = address.trim();
        assert!(
            !address.is_empty(),
            "dbus-daemon printed no address for the private bus"
        );
        #[expect(unsafe_code, reason = "isolated integration test environment")]
        // SAFETY: this binary has one test, with no other environment readers;
        // no library worker threads have been started yet.
        unsafe {
            std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address);
        };
        Self(child)
    }

    fn kill(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        self.kill();
    }
}

#[tokio::test]
async fn a_dead_bus_is_reported_lost() {
    let mut bus = PrivateBus::spawn();
    let served = ZbusBus::serve().await.expect("serve on the private bus");
    let lost = served.lost();

    // Not lost while the bus is up: the future must not resolve early, or the
    // daemon would exit at startup.
    tokio::pin!(lost);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), lost.as_mut())
            .await
            .is_err(),
        "reported lost while the bus is alive"
    );

    bus.kill();

    tokio::time::timeout(Duration::from_secs(5), lost)
        .await
        .expect("bus death not detected within 5s");
}
