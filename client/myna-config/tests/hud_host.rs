//! The HUD host supervisor against a private session bus and a fake HUD
//! script that records what happens to it.

#![expect(clippy::panic, reason = "integration test helpers")]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::io::BufRead;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gio::glib::{MainContext, Variant};
use gio::prelude::*;

const NAME: &str = "com.canonical.Myna.Dictation";

struct Killer(Child);

impl Drop for Killer {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

const IFACE_XML: &str = "<node><interface name='com.canonical.Myna.Dictation'>\
    <method name='RegisterClient'><arg type='u' direction='out'/></method>\
    <method name='UnregisterClient'><arg type='u' direction='out'/></method>\
    </interface>\
    <interface name='org.freedesktop.DBus.Properties'>\
    <method name='Get'><arg type='s' direction='in'/><arg type='s' direction='in'/>\
    <arg type='v' direction='out'/></method>\
    </interface></node>";

/// The daemon's side of the bus: owns the name on request, and answers
/// `RegisterClient`/`UnregisterClient` by logging "register <sender>" into the
/// fake HUD's log, so the order of the two is observable. It lives on a thread
/// with a main context of its own, because tests run on parallel threads.
struct Daemon {
    commands: std::sync::mpsc::Sender<(&'static str, std::sync::mpsc::Sender<()>)>,
    context: MainContext,
}

impl Daemon {
    /// `packaging` is the daemon's `Packaging` property, or none for a
    /// daemon released before it.
    fn start(address: &str, log: PathBuf, packaging: Option<String>) -> Self {
        let (commands, inbox) =
            std::sync::mpsc::channel::<(&'static str, std::sync::mpsc::Sender<()>)>();
        let context = MainContext::new();
        let address = address.to_owned();
        let owned = context.clone();
        let (ready_tx, ready) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            owned
                .with_thread_default(|| {
                    let conn = owned
                        .block_on(gio::DBusConnection::for_address_future(
                            &address,
                            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                            None,
                        ))
                        .unwrap();
                    let info = gio::DBusNodeInfo::for_xml(IFACE_XML).unwrap();
                    let _registration = conn
                        .register_object(
                            "/com/canonical/Myna/Dictation",
                            &info
                                .lookup_interface("com.canonical.Myna.Dictation")
                                .unwrap(),
                        )
                        .method_call(move |_, sender, _, _, method, _, invocation| {
                            use std::io::Write;
                            let verb = if method == "RegisterClient" {
                                "register"
                            } else {
                                "unregister"
                            };
                            let mut file = std::fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&log)
                                .unwrap();
                            writeln!(file, "{verb} {}", sender.unwrap_or("")).unwrap();
                            invocation.return_value(Some(&(1u32,).to_variant()));
                        })
                        .build()
                        .unwrap();
                    let _properties = conn
                        .register_object(
                            "/com/canonical/Myna/Dictation",
                            &info
                                .lookup_interface("org.freedesktop.DBus.Properties")
                                .unwrap(),
                        )
                        .method_call(move |_, _, _, _, _, _, invocation| match &packaging {
                            Some(wire) => {
                                invocation.return_value(Some(&(wire.to_variant(),).to_variant()));
                            }
                            None => invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.UnknownProperty",
                                "no Packaging",
                            ),
                        })
                        .build()
                        .unwrap();
                    ready_tx.send(()).unwrap();
                    loop {
                        owned.iteration(true);
                        match inbox.try_recv() {
                            Ok((method, done)) => {
                                conn.call_sync(
                                    Some("org.freedesktop.DBus"),
                                    "/org/freedesktop/DBus",
                                    "org.freedesktop.DBus",
                                    method,
                                    Some(&if method == "RequestName" {
                                        Variant::tuple_from_iter([
                                            NAME.to_variant(),
                                            0u32.to_variant(),
                                        ])
                                    } else {
                                        Variant::tuple_from_iter([NAME.to_variant()])
                                    }),
                                    None,
                                    gio::DBusCallFlags::NONE,
                                    5000,
                                    None::<&gio::Cancellable>,
                                )
                                .unwrap();
                                let _sent = done.send(());
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => {}
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                        }
                    }
                })
                .unwrap();
        });
        ready.recv().unwrap();
        Self { commands, context }
    }

    fn call(&self, method: &'static str) {
        let (done, finished) = std::sync::mpsc::channel();
        self.commands.send((method, done)).unwrap();
        self.context.wakeup();
        finished.recv().unwrap();
    }
}

struct Rig {
    dir: PathBuf,
    address: String,
    _bus: Killer,
    daemon: Daemon,
    host: Option<Child>,
    /// Whether the host is told the HUD by `$MYNA_HUD_BINARY`.
    overridden: bool,
}

impl Rig {
    /// `body` is the fake HUD's script; it gets the log path as `$LOG`.
    fn new(tag: &str, body: &str, grace_ms: &str) -> Self {
        Self::build(tag, body, grace_ms, None, true)
    }

    /// A rig whose daemon says it is packaged as `packaging`, and whose HUD
    /// is the `myna-hud` on the host's `PATH`, with no override.
    fn native(tag: &str, packaging: &str) -> Self {
        Self::build(tag, WELL_BEHAVED, "3000", Some(packaging.to_owned()), false)
    }

    fn build(
        tag: &str,
        body: &str,
        grace_ms: &str,
        packaging: Option<String>,
        overridden: bool,
    ) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hud-host-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("hud");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nLOG={0}/log\necho \"start $*\" >> $LOG\necho \"${{GSK_RENDERER-unset}}\" > {0}/renderer\n{body}\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let captions = dir.join("captions");
        std::fs::write(
            &captions,
            format!(
                "#!/bin/sh\nLOG={0}/captions-log\necho \"start $*\" >> $LOG\necho \"${{GSK_RENDERER-unset}}\" > {0}/captions-renderer\n{WELL_BEHAVED}\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&captions, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::os::unix::fs::symlink(&script, dir.join("bin/myna-hud")).unwrap();

        let mut bus = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon is installed where the suites run");
        let mut address = String::new();
        std::io::BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();
        let daemon = Daemon::start(&address, dir.join("log"), packaging);
        let mut rig = Self {
            dir,
            address,
            _bus: Killer(bus),
            daemon,
            host: None,
            overridden,
        };
        rig.host = Some(rig.start_host(grace_ms));
        rig
    }

    fn start_host(&self, grace_ms: &str) -> Child {
        self.start_host_on(grace_ms, &[])
    }

    /// The host as a session with only the display variables `vars` starts it.
    fn start_host_on(&self, grace_ms: &str, vars: &[(&str, &str)]) -> Child {
        // A native host looks beside itself first, and the build's own
        // myna-hud sits beside the built host: run a copy next to the fake.
        let exe = if self.overridden {
            PathBuf::from(env!("CARGO_BIN_EXE_myna-hud-host"))
        } else {
            let copy = self.dir.join("bin/myna-hud-host");
            if !copy.exists() {
                std::fs::copy(env!("CARGO_BIN_EXE_myna-hud-host"), &copy).unwrap();
            }
            copy
        };
        let mut command = Command::new(exe);
        for name in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_SESSION_TYPE",
            "XDG_SESSION_ID",
        ] {
            command.env_remove(name);
        }
        command
            .env("MYNA_HUD_HOST_DISPLAY_WAIT_MS", "1500")
            .envs(vars.iter().copied())
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env("MYNA_CAPTIONS_BINARY", self.dir.join("captions"))
            .env("MYNA_HUD_HOST_GRACE_MS", grace_ms);
        if self.overridden {
            command.env("MYNA_HUD_BINARY", self.dir.join("hud"));
        } else {
            command
                .env_remove("MYNA_HUD_BINARY")
                .env("PATH", self.dir.join("bin"));
        }
        command.stderr(Stdio::piped());
        // A copy written while another test thread forks stays open for
        // writing in that child until it execs: ETXTBSY until then.
        let mut tries = 0;
        loop {
            match command.spawn() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                spawned => return spawned.unwrap(),
            }
        }
    }

    fn daemon_up(&self) {
        self.daemon.call("RequestName");
    }

    fn daemon_down(&self) {
        self.daemon.call("ReleaseName");
    }

    fn log(&self) -> Vec<String> {
        self.log_of("log")
    }

    fn log_of(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.join(name))
            .ok()
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn wait_for(&self, what: &str, done: impl Fn(&[String]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if done(&self.log()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for {what}; log: {:?}", self.log());
    }

    fn count(log: &[String], prefix: &str) -> usize {
        log.iter().filter(|line| line.starts_with(prefix)).count()
    }

    #[expect(clippy::unused_self, reason = "test rig helper method")]
    fn settle(&self) {
        std::thread::sleep(Duration::from_millis(700));
    }

    /// Wait for the host to leave on its own, its HUD stopped first.
    fn ends_with_its_hud(&self, mut host: Child) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = host.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                drop(host.kill());
                panic!("the host outlived its display");
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        assert!(status.success(), "{status:?}");
        self.wait_for("term", |log| log.iter().any(|l| l == "term"));
        assert!(!self.running(&self.marker()));
    }

    /// Replace the host started without a display by one started with `vars`.
    fn restart_host_on(&mut self, vars: &[(&str, &str)]) -> Child {
        let mut idle = self.host.take().unwrap();
        drop(idle.kill());
        drop(idle.wait());
        self.start_host_on("3000", vars)
    }

    #[expect(clippy::unused_self, reason = "test rig helper method")]
    fn running(&self, marker: &str) -> bool {
        Command::new("pgrep")
            .args(["-f", marker])
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(mut host) = self.host.take() {
            drop(host.kill());
            drop(host.wait());
        }
        drop(Command::new("pkill").args(["-f", &self.marker()]).status());
        let captions = self.dir.join("captions").display().to_string();
        drop(Command::new("pkill").args(["-f", &captions]).status());
        drop(std::fs::remove_dir_all(&self.dir));
    }
}

impl Rig {
    fn marker(&self) -> String {
        self.dir.join("hud").display().to_string()
    }
}

const WELL_BEHAVED: &str = "trap 'echo term >> $LOG; exit 0' TERM\nwhile :; do sleep 0.05; done";

#[test]
fn the_hud_runs_only_while_the_daemon_owns_the_name() {
    let rig = Rig::new("lifecycle", WELL_BEHAVED, "3000");
    rig.settle();
    assert!(rig.log().is_empty(), "no daemon, no HUD");

    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);
    rig.daemon_down();
    rig.wait_for("term", |log| log.iter().any(|l| l == "term"));
    rig.settle();
    assert_eq!(Rig::count(&rig.log(), "start"), 1);

    rig.daemon_up();
    rig.wait_for("start again", |log| Rig::count(log, "start") == 2);
}

/// The HUD takes seconds to register itself, and until something is
/// registered the daemon shows toasts: the host's registration must be on the
/// daemon's books before the HUD even starts.
/// The daemon says how it is packaged and the host runs that HUD: a native
/// daemon's `myna-hud` from the path, where no `snap` exists to be run.
#[test]
fn a_native_daemons_hud_is_the_myna_hud_beside_the_host() {
    let rig = Rig::native("native", r#"{"kind":"native"}"#);
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);
    assert_eq!(rig.log()[1], "start --host x11", "{:?}", rig.log());
}

/// GTK's Vulkan renderer crashed the pill on a software rasteriser: the host
/// starts each child on a GL or Cairo renderer, and leaves a session's own
/// choice alone.
#[test]
fn the_children_are_started_on_a_renderer_that_is_not_vulkan() {
    let rig = Rig::new("renderer", WELL_BEHAVED, "3000");
    rig.daemon_up();
    rig.wait_for("both start", |log| {
        Rig::count(log, "start") == 1 && Rig::count(&rig.log_of("captions-log"), "start") == 1
    });
    rig.settle();
    assert_eq!(rig.log_of("renderer"), ["ngl"]);
    assert_eq!(rig.log_of("captions-renderer"), ["cairo"]);
}

/// A daemon released before the property reads as the snap: the host asks
/// for `snap run`, which is not installed here, and starts nothing.
#[test]
fn a_daemon_without_packaging_is_the_snap_and_never_a_system_binary() {
    let rig = Rig::build("legacy", WELL_BEHAVED, "3000", None, false);
    rig.daemon_up();
    rig.wait_for("registration", |log| Rig::count(log, "register") >= 1);
    rig.settle();
    assert_eq!(Rig::count(&rig.log(), "start"), 0, "{:?}", rig.log());
}

#[test]
fn the_host_registers_with_the_daemon_before_it_starts_the_hud() {
    let rig = Rig::new("register", WELL_BEHAVED, "3000");
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);
    let log = rig.log();
    assert!(log[0].starts_with("register :1."), "{log:?}");
    assert_eq!(log[1], "start --host x11", "{log:?}");
    assert_eq!(Rig::count(&log, "register"), 1, "{log:?}");
}

/// The captions window comes and goes with the daemon beside the HUD, but
/// only reads the daemon: it is no client to register.
#[test]
fn the_captions_window_runs_beside_the_hud_unregistered() {
    let rig = Rig::new("captions", WELL_BEHAVED, "3000");
    rig.settle();
    assert!(
        rig.log_of("captions-log").is_empty(),
        "no daemon, no captions"
    );
    rig.daemon_up();
    rig.wait_for("both start", |log| {
        Rig::count(log, "start") == 1 && Rig::count(&rig.log_of("captions-log"), "start") == 1
    });
    assert_eq!(rig.log_of("captions-log")[0], "start --host x11");
    assert_eq!(Rig::count(&rig.log(), "register"), 1, "{:?}", rig.log());
    rig.daemon_down();
    rig.wait_for("captions stop", |_| {
        rig.log_of("captions-log").iter().any(|l| l == "term")
    });
}

#[test]
fn a_daemon_that_comes_back_is_registered_with_again() {
    let rig = Rig::new("reregister", WELL_BEHAVED, "3000");
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);
    rig.daemon_down();
    rig.wait_for("term", |log| log.iter().any(|l| l == "term"));
    rig.daemon_up();
    rig.wait_for("second start", |log| Rig::count(log, "start") == 2);
    let log = rig.log();
    assert_eq!(Rig::count(&log, "register"), 2, "{log:?}");
    assert_eq!(Rig::count(&log, "unregister"), 0, "{log:?}");
}

#[test]
fn a_hud_that_crashes_is_started_again() {
    let body =
        "if [ ! -e $LOG.crashed ]; then touch $LOG.crashed; exit 1; fi\n".to_owned() + WELL_BEHAVED;
    let rig = Rig::new("crash", &body, "3000");
    rig.daemon_up();
    rig.wait_for("respawn", |log| Rig::count(log, "start") == 2);
    rig.settle();
    assert_eq!(Rig::count(&rig.log(), "start"), 2);
}

#[test]
fn exit_78_ends_it_for_the_session() {
    let rig = Rig::new("cannot-host", "exit 78", "3000");
    rig.daemon_up();
    rig.wait_for("unregister", |log| Rig::count(log, "unregister") == 1);
    rig.daemon_down();
    rig.daemon_up();
    rig.settle();
    rig.settle();
    assert_eq!(Rig::count(&rig.log(), "start"), 1);
    // It withdrew its pill on the first 78, and the second daemon never
    // got a registration at all.
    let log = rig.log();
    assert_eq!(Rig::count(&log, "register"), 1, "{log:?}");
    assert_eq!(Rig::count(&log, "unregister"), 1, "{log:?}");
}

#[test]
fn a_hud_that_ignores_term_is_killed_after_the_grace() {
    let rig = Rig::new(
        "stubborn",
        "trap '' TERM\nwhile :; do sleep 0.05; done",
        "200",
    );
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);
    assert!(rig.running(&rig.marker()));
    rig.daemon_down();
    let deadline = Instant::now() + Duration::from_secs(5);
    while rig.running(&rig.marker()) {
        assert!(Instant::now() < deadline, "the HUD outlived the grace");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn stopping_the_supervisor_stops_the_hud() {
    let mut rig = Rig::new("shutdown", WELL_BEHAVED, "3000");
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);
    let mut host = rig.host.take().unwrap();
    #[expect(
        unsafe_code,
        reason = "send SIGTERM to spawned test hud-host child via kill(2)"
    )]
    // SAFETY: signalling our own child by pid.
    unsafe {
        libc::kill(i32::try_from(host.id()).unwrap(), libc::SIGTERM)
    };
    let status = host.wait().unwrap();
    assert!(status.success(), "{status:?}");
    rig.wait_for("term", |log| log.iter().any(|l| l == "term"));
    assert!(!rig.running(&rig.marker()));
    rig.wait_for("unregister", |log| Rig::count(log, "unregister") == 1);
}

#[test]
fn a_missing_hud_binary_is_logged_and_not_fatal() {
    let rig = Rig::new("missing", WELL_BEHAVED, "3000");
    let output = Command::new(env!("CARGO_BIN_EXE_myna-hud-host"))
        .env("DBUS_SESSION_BUS_ADDRESS", &rig.address)
        .env("MYNA_HUD_BINARY", rig.dir.join("nope"))
        .env("MYNA_CAPTIONS_BINARY", rig.dir.join("nor-this"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("nope") && said.contains("nor-this"), "{said}");
}

/// An X server on a free display, until dropped.
struct Xvfb(Child, String);

impl Xvfb {
    fn start() -> Option<Self> {
        let mut child = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-nolisten",
                "tcp",
                "-screen",
                "0",
                "64x64x8",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut number = String::new();
        std::io::BufReader::new(child.stdout.take()?)
            .read_line(&mut number)
            .ok()?;
        Some(Self(child, format!(":{}", number.trim())))
    }

    fn stop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A logout leaves the user manager, and so the session bus, running: the
/// display going away, and not coming back, says the session is over.
#[test]
fn the_host_and_its_hud_end_with_the_display() {
    let Some(mut xvfb) = Xvfb::start() else {
        eprintln!("skipped: no Xvfb to stand in for the session's display");
        return;
    };
    let mut rig = Rig::new("display", WELL_BEHAVED, "3000");
    let host = rig.restart_host_on(&[("DISPLAY", &xvfb.1)]);
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);

    xvfb.stop();
    rig.ends_with_its_hud(host);
}

/// On Wayland the compositor's socket is the session's display: the HUD is
/// a layer surface on it, and the host ends when the compositor goes. Only
/// the socket matters to the host, so a listener stands in for `KWin`.
#[test]
fn on_wayland_the_hud_is_a_layer_surface_and_ends_with_the_compositor() {
    let mut rig = Rig::new("wayland", WELL_BEHAVED, "3000");
    let socket = rig.dir.join("wayland-test");
    let compositor = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    // Xwayland's DISPLAY is in a Plasma session too; Wayland wins.
    let host = rig.restart_host_on(&[
        ("WAYLAND_DISPLAY", socket.to_str().unwrap()),
        ("DISPLAY", ":nowhere"),
    ]);
    compositor.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let client = loop {
        if let Ok((client, _)) = compositor.accept() {
            break client;
        }
        assert!(
            Instant::now() < deadline,
            "the host never connected to the compositor"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);
    assert!(
        rig.log().contains(&"start --host layer-shell".to_owned()),
        "{:?}",
        rig.log()
    );

    drop((client, compositor));
    rig.ends_with_its_hud(host);
}

/// A compositor that crashes is started again within seconds: the host
/// stops its HUD with the display and starts it again on the new one.
#[test]
fn a_display_that_comes_back_gets_its_hud_again() {
    let mut rig = Rig::new("wayland-back", WELL_BEHAVED, "3000");
    let socket = rig.dir.join("wayland-test");
    let compositor = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let mut host = rig.restart_host_on(&[
        ("WAYLAND_DISPLAY", socket.to_str().unwrap()),
        ("MYNA_HUD_HOST_DISPLAY_WAIT_MS", "30000"),
    ]);
    compositor.set_nonblocking(true).unwrap();
    let client = loop {
        if let Ok((client, _)) = compositor.accept() {
            break client;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);

    drop((client, compositor));
    rig.wait_for("term", |log| log.iter().any(|l| l == "term"));
    assert!(host.try_wait().unwrap().is_none(), "the host left at once");

    std::fs::remove_file(&socket).unwrap();
    let _again = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    rig.wait_for("start", |log| Rig::count(log, "start") == 2);
    assert!(host.try_wait().unwrap().is_none());
    drop(host.kill());
    drop(host.wait());
}

/// A logout is told from a crash by logind: the session is closing, so the
/// host leaves at once instead of waiting for a display that will not return.
#[test]
fn a_session_that_is_closing_ends_the_host_without_the_wait() {
    let mut rig = Rig::new("closing", WELL_BEHAVED, "3000");
    let sessions = rig.dir.join("sessions");
    std::fs::create_dir(&sessions).unwrap();
    std::fs::write(sessions.join("7"), "STATE=active\n").unwrap();
    let socket = rig.dir.join("wayland-test");
    let compositor = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let host = rig.restart_host_on(&[
        ("WAYLAND_DISPLAY", socket.to_str().unwrap()),
        ("XDG_SESSION_ID", "7"),
        ("MYNA_HUD_HOST_SESSIONS", sessions.to_str().unwrap()),
        ("MYNA_HUD_HOST_DISPLAY_WAIT_MS", "60000"),
    ]);
    compositor.set_nonblocking(true).unwrap();
    let client = loop {
        if let Ok((client, _)) = compositor.accept() {
            break client;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);

    std::fs::write(sessions.join("7"), "STATE=closing\n").unwrap();
    drop((client, compositor));
    rig.ends_with_its_hud(host);
}

/// A host a script or service started has no `XDG_SESSION_ID`: logind names
/// the user's graphical session in its user file, and a logout is told from a
/// crash by that session just the same.
#[test]
fn a_host_outside_the_session_finds_it_and_ends_with_it() {
    use std::os::unix::fs::MetadataExt;
    let mut rig = Rig::new("outside", WELL_BEHAVED, "3000");
    let sessions = rig.dir.join("sessions");
    let users = rig.dir.join("users");
    std::fs::create_dir(&sessions).unwrap();
    std::fs::create_dir(&users).unwrap();
    std::fs::write(sessions.join("9"), "STATE=active\n").unwrap();
    let uid = std::fs::metadata("/proc/self").unwrap().uid();
    std::fs::write(users.join(uid.to_string()), "STATE=active\nDISPLAY=9\n").unwrap();
    let socket = rig.dir.join("wayland-test");
    let compositor = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let host = rig.restart_host_on(&[
        ("WAYLAND_DISPLAY", socket.to_str().unwrap()),
        ("XDG_SESSION_ID", ""),
        ("MYNA_HUD_HOST_SESSIONS", sessions.to_str().unwrap()),
        ("MYNA_HUD_HOST_USERS", users.to_str().unwrap()),
        ("MYNA_HUD_HOST_DISPLAY_WAIT_MS", "60000"),
    ]);
    compositor.set_nonblocking(true).unwrap();
    let client = loop {
        if let Ok((client, _)) = compositor.accept() {
            break client;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);

    std::fs::write(sessions.join("9"), "STATE=closing\n").unwrap();
    drop((client, compositor));
    rig.ends_with_its_hud(host);
}

#[test]
fn a_host_with_no_display_runs_on() {
    let rig = Rig::new("no-display", WELL_BEHAVED, "3000");
    rig.settle();
    assert!(rig.host.is_some());
    rig.daemon_up();
    rig.wait_for("start", |log| Rig::count(log, "start") == 1);
}
