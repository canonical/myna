// tests/layer_shell_host.rs - `myna-captions --host layer-shell` as a
// wlr-layer-shell surface, read back from the requests it sends.
//
// The real binary runs under a headless sway of its own against a fake
// daemon on a private bus, with libwayland's request log on: the surface's
// layer, anchor, margins (its place) and keyboard interactivity as a
// compositor receives them, the same place when the words go and come back,
// and after a restart.
//
// Needs sway and dbus-daemon, which the workshop has; it fails without them.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk::glib;

const WAIT: Duration = Duration::from_secs(20);
const BUS_NAME: &str = "com.canonical.Myna.Dictation";
const OBJECT_PATH: &str = "/com/canonical/Myna/Dictation";
const DAEMON: &str = r#"<node><interface name="com.canonical.Myna.Dictation">
    <property name="Captions" type="s" access="read"/>
    <property name="CaptionsLook" type="s" access="read"/>
</interface></node>"#;
const WORDS: &str = r#"{"captions":[{"id":"video","name":"Video","status":"listening",
    "text":"Hello there","stable":11,"past":0}]}"#;
const NO_WORDS: &str = r#"{"captions":[]}"#;

fn wait_for<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A directory of the test's own, gone on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&path));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

/// A process killed on drop.
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

fn sway(runtime: &Path) -> (Killed, String) {
    let config = runtime.join("sway-config");
    std::fs::write(&config, "xwayland disable\n").unwrap();
    let compositor = Command::new("sway")
        .arg("-c")
        .arg(&config)
        .env("XDG_RUNTIME_DIR", runtime)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("sway (the workshop installs it)");
    let display = wait_for("sway makes a Wayland socket", || {
        std::fs::read_dir(runtime)
            .ok()?
            .flatten()
            .find_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let locked = runtime.join(format!("{name}.lock")).exists();
                (name.starts_with("wayland-") && !name.contains('.') && locked).then_some(name)
            })
    });
    (Killed(compositor), display)
}

fn private_bus() -> (Killed, String) {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Killed(daemon), address.trim().to_string())
}

/// The daemon's `Captions` property on a bus, served from a thread and main
/// context of its own until dropped.
struct FakeDaemon {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

/// The daemon on `address`, saying what `says` holds.
fn fake_daemon(address: String, says: Arc<Mutex<String>>) -> FakeDaemon {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopping = Arc::clone(&stop);
    let thread = std::thread::spawn(move || {
        let context = glib::MainContext::new();
        let _default = context.acquire().unwrap();
        context
            .with_thread_default(|| {
                let bus = gio::DBusConnection::for_address_sync(
                    &address,
                    gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                    None,
                    gio::Cancellable::NONE,
                )
                .unwrap();
                let node = gio::DBusNodeInfo::for_xml(DAEMON).unwrap();
                let read = Arc::clone(&says);
                let served = bus
                    .register_object(OBJECT_PATH, &node.lookup_interface(BUS_NAME).unwrap())
                    .property(move |_, _, _, _, name| match name {
                        "Captions" => read.lock().unwrap().to_variant(),
                        _ => "".to_variant(),
                    })
                    .build()
                    .unwrap();
                let name = gio::bus_own_name_on_connection(
                    &bus,
                    BUS_NAME,
                    gio::BusNameOwnerFlags::NONE,
                    |_, _| {},
                    |_, _| {},
                );
                let mut said = says.lock().unwrap().clone();
                while !stopping.load(std::sync::atomic::Ordering::Relaxed) {
                    context.iteration(false);
                    let now = says.lock().unwrap().clone();
                    if now != said {
                        let changed = HashMap::from([("Captions", now.to_variant())]);
                        let args = (BUS_NAME, changed, Vec::<String>::new()).to_variant();
                        bus.emit_signal(
                            None,
                            OBJECT_PATH,
                            "org.freedesktop.DBus.Properties",
                            "PropertiesChanged",
                            Some(&args),
                        )
                        .unwrap();
                        said = now;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                gio::bus_unown_name(name);
                bus.unregister_object(served).unwrap();
                bus.close_sync(gio::Cancellable::NONE).unwrap();
            })
            .unwrap();
    });
    FakeDaemon {
        stop,
        thread: Some(thread),
    }
}

/// The window's protocol log, as libwayland writes it.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    /// The requests sent on the layer surface made after line `from`, once
    /// they hold every one of `expected`: `(line count, calls)`.
    fn surface_after(&self, from: usize, expected: &[&str], when: &str) -> (usize, Vec<String>) {
        let last = std::cell::RefCell::new(Vec::new());
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(found) = self.surface_calls(from) {
                if expected.iter().all(|e| found.1.iter().any(|c| c == e)) {
                    return found;
                }
                last.replace(found.1);
            }
            assert!(
                Instant::now() < deadline,
                "{when}: {expected:?} not all in {:?}",
                last.borrow()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn surface_calls(&self, from: usize) -> Option<(usize, Vec<String>)> {
        {
            let lines = self.lines();
            let made =
                lines.iter().skip(from).position(|l| {
                    l.contains(".get_layer_surface(") && l.contains("myna-captions")
                })? + from;
            let id = id_after(lines.get(made)?, "new id zwlr_layer_surface_v1#")?;
            let target = format!("zwlr_layer_surface_v1#{id}.");
            let calls: Vec<String> = lines
                .get(made..)?
                .iter()
                .filter_map(|l| l.split_once(" -> ").map(|(_, sent)| sent))
                .filter_map(|sent| sent.strip_prefix(&target).map(str::to_string))
                .collect();
            Some((lines.len(), calls))
        }
    }
}

fn id_after(text: &str, prefix: &str) -> Option<u32> {
    let rest = text.get(text.find(prefix)? + prefix.len()..)?;
    rest.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

fn captions(runtime: &Path, config: &Path, display: &str, bus: &str, log: &Log) -> Killed {
    let mut child = Command::new(env!("CARGO_BIN_EXE_myna-captions"))
        .args(["--host", "layer-shell"])
        .env("XDG_RUNTIME_DIR", runtime)
        .env("XDG_CONFIG_HOME", config)
        .env("WAYLAND_DISPLAY", display)
        .env("DBUS_SESSION_BUS_ADDRESS", bus)
        .env("WAYLAND_DEBUG", "client")
        .env("GDK_BACKEND", "wayland")
        .env("GSETTINGS_BACKEND", "memory")
        .env_remove("DISPLAY")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = Arc::clone(&log.0);
    let stderr = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            lines.lock().unwrap().push(line);
        }
    });
    Killed(child)
}

/// Above every window, anchored top left with its place as margins, and
/// never the keyboard's: so it is through the words going and coming back,
/// and again after a restart.
#[test]
fn the_captions_window_is_a_layer_surface_that_keeps_its_place() {
    let runtime = Scratch::new("myna-captions-sway");
    let config = Scratch::new("myna-captions-config");
    std::fs::create_dir_all(config.0.join("myna")).unwrap();
    std::fs::write(
        config.0.join("myna").join("captions-window"),
        "100 200 500 150\n",
    )
    .unwrap();
    let (_sway, display) = sway(&runtime.0);
    let (_bus, address) = private_bus();
    let says = Arc::new(Mutex::new(WORDS.to_string()));
    let _daemon = fake_daemon(address.clone(), Arc::clone(&says));

    let expected = [
        // Top and left (zwlr_layer_surface_v1 anchor bits 1 | 4).
        "set_anchor(5)",
        // Top, right, bottom, left: the saved place.
        "set_margin(200, 0, 0, 100)",
        "set_keyboard_interactivity(0)",
        "set_size(500, 150)",
    ];

    let log = Log::default();
    let first = captions(&runtime.0, &config.0, &display, &address, &log);
    let (seen, _) = log.surface_after(0, &expected, "first shown");
    assert!(
        log.lines()
            .iter()
            .any(|l| l.contains(".get_layer_surface(") && l.contains(", 3, \"myna-captions\"")),
        "not on the overlay layer"
    );

    *says.lock().unwrap() = NO_WORDS.to_string();
    wait_for("the window goes with the words", || {
        log.lines()
            .get(seen..)?
            .iter()
            .any(|l| l.contains("zwlr_layer_surface_v1#") && l.contains(".destroy()"))
            .then_some(())
    });
    let gone = log.lines().len();
    *says.lock().unwrap() = WORDS.to_string();
    log.surface_after(gone, &expected, "back with the words");

    drop(first);
    let log = Log::default();
    let _second = captions(&runtime.0, &config.0, &display, &address, &log);
    log.surface_after(0, &expected, "after a restart");
}
