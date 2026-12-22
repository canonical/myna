// tests/x11_host_resize.rs - `myna-hud --host x11` never lays its window
// out below the content's minimum while the pill changes size.
//
// GDK counts its own resize requests and lays the window out at whatever
// size the next ConfigureNotify carries, which need not be the reply to its
// resize. A window manager answers every configure request, a move included
// (ICCCM 4.1.5), so a move sent by the host while a resize is in flight can
// hand GDK the old size: "Gtk-CRITICAL: Allocation height too small", seen
// on Xubuntu. This window manager answers as xfwm4 does, a little late as
// xfwm4 is under load, and the HUD is driven through every size change a
// dictation makes, the held-text draft included. Gated like the other GTK
// suites (`ui-check`).

#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test helpers"
)]

mod support;

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, CONFIGURE_NOTIFY_EVENT, ChangeWindowAttributesAux, ConfigureNotifyEvent,
    ConfigureWindowAux, ConnectionExt as _, EventMask, MapState, Window,
};
use x11rb::rust_connection::RustConnection;

use myna_hud::bubble::{MAX_WIDTH, PILL_GAP, SCREEN_MARGIN};
use myna_platform::status_surface::{BOTTOM_MARGIN, Point, Rect, Size, placement};
use support::{Headless, Hud, PrivateBus, dictation, wait_until};

/// How late the window manager answers each request.
const LAG: Duration = Duration::from_millis(3);
const CYCLES: usize = 25;

/// A window manager that grants every request late, as xfwm4 does: a managed
/// window's size held within its `WM_NORMAL_HINTS` limits, and every request
/// for it, and its map, answered with a synthetic `ConfigureNotify` of its
/// geometry then.
fn window_manager(display: &str) {
    let (conn, screen) = x11rb::connect(Some(display)).expect("wm connection");
    let root = conn.setup().roots[screen].root;
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new()
            .event_mask(EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY),
    )
    .unwrap()
    .check()
    .expect("become the window manager");
    std::thread::spawn(move || {
        let mut managed: Vec<Window> = Vec::new();
        loop {
            let Ok(event) = conn.wait_for_event() else {
                return;
            };
            #[expect(
                clippy::wildcard_enum_match_arm,
                reason = "other X11 events are ignored by the mock WM"
            )]
            match event {
                Event::ConfigureRequest(e) => {
                    std::thread::sleep(LAG);
                    let mut request = ConfigureWindowAux::from_configure_request(&e);
                    if managed.contains(&e.window) {
                        let limits = size_limits(&conn, e.window);
                        request.width = request.width.map(|w| limits.0.clamp(w));
                        request.height = request.height.map(|h| limits.1.clamp(h));
                    }
                    drop(conn.configure_window(e.window, &request));
                    if managed.contains(&e.window) {
                        let _ = synthetic_configure(&conn, root, e.window);
                    }
                    drop(conn.flush());
                }
                Event::MapRequest(e) => {
                    std::thread::sleep(LAG);
                    if !managed.contains(&e.window) {
                        managed.push(e.window);
                    }
                    drop(conn.map_window(e.window));
                    let _ = synthetic_configure(&conn, root, e.window);
                    drop(conn.flush());
                }
                Event::UnmapNotify(e) => managed.retain(|&w| w != e.window),
                _ => {}
            }
        }
    });
}

/// A window's `WM_NORMAL_HINTS` width and height limits.
fn size_limits(conn: &RustConnection, window: Window) -> (Limit, Limit) {
    let hints: Vec<u32> = conn
        .get_property(
            false,
            window,
            AtomEnum::WM_NORMAL_HINTS,
            AtomEnum::ANY,
            0,
            18,
        )
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(Iterator::collect))
        .unwrap_or_default();
    let field = |flag: u32, index: usize| {
        (hints.len() > index + 1 && hints[0] & flag != 0).then(|| (hints[index], hints[index + 1]))
    };
    let (min, max) = (field(16, 5), field(32, 7));
    (
        Limit(min.map(|m| m.0), max.map(|m| m.0)),
        Limit(min.map(|m| m.1), max.map(|m| m.1)),
    )
}

struct Limit(Option<u32>, Option<u32>);

impl Limit {
    fn clamp(&self, value: u32) -> u32 {
        let value = self.1.map_or(value, |max| value.min(max));
        self.0.map_or(value, |min| value.max(min))
    }
}

fn synthetic_configure(conn: &RustConnection, root: Window, window: Window) -> Option<()> {
    let geometry = conn.get_geometry(window).ok()?.reply().ok()?;
    let at = conn
        .translate_coordinates(window, root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    let event = ConfigureNotifyEvent {
        response_type: CONFIGURE_NOTIFY_EVENT,
        sequence: 0,
        event: window,
        window,
        above_sibling: x11rb::NONE,
        x: at.dst_x,
        y: at.dst_y,
        width: geometry.width,
        height: geometry.height,
        border_width: 0,
        override_redirect: false,
    };
    conn.send_event(false, window, EventMask::STRUCTURE_NOTIFY, event)
        .ok()?;
    Some(())
}

fn hud_window(conn: &RustConnection, root: Window) -> Option<Window> {
    let tree = conn.query_tree(root).ok()?.reply().ok()?;
    tree.children.into_iter().find(|&w| {
        conn.get_window_attributes(w)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|a| a.map_state == MapState::VIEWABLE)
    })
}

fn centred(conn: &RustConnection, root: Window, window: Window) -> bool {
    let (Some(geometry), Some(at)) = (
        conn.get_geometry(window).ok().and_then(|c| c.reply().ok()),
        conn.translate_coordinates(window, root, 0, 0)
            .ok()
            .and_then(|c| c.reply().ok()),
    ) else {
        return false;
    };
    let size = Size {
        width: geometry.width.into(),
        height: geometry.height.into(),
    };
    let Some(root_geometry) = conn.get_geometry(root).ok().and_then(|c| c.reply().ok()) else {
        return false;
    };
    let screen = Rect {
        x: 0,
        y: 0,
        width: root_geometry.width.into(),
        height: root_geometry.height.into(),
    };
    Point {
        x: at.dst_x.into(),
        y: at.dst_y.into(),
    } == placement(screen, size, BOTTOM_MARGIN)
}

#[test]
fn the_pill_is_never_laid_out_under_its_content() {
    const LONG: &str = "Password field skipped (focused field is secure)";
    if std::env::var_os("MYNA_HUD_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_HUD_GTK_TESTS=1");
        return;
    }
    let bus = PrivateBus::spawn().expect("dbus-daemon");
    let headless = Headless::spawn("1024x768x24").expect("Xvfb");
    let (conn, screen) = x11rb::connect(Some(&headless.display)).expect("connect to Xvfb");
    let root = conn.setup().roots[screen].root;
    window_manager(&headless.display);

    let publisher = dictation::serve(&bus.address, "idle");

    let mut hud = Hud(Command::new(env!("CARGO_BIN_EXE_myna-hud"))
        .args(["--host", "x11"])
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("DISPLAY", &headless.display)
        .env("GIO_USE_VFS", "local")
        .env("GSETTINGS_BACKEND", "memory")
        .env_remove("WAYLAND_DISPLAY")
        .env("GDK_BACKEND", "x11")
        .env_remove("GDK_SCALE")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn myna-hud"));
    let criticals = Arc::new(AtomicUsize::new(0));
    let log = Arc::new(Mutex::new(Vec::new()));
    {
        let stderr = hud.0.stderr.take().unwrap();
        let (criticals, log) = (Arc::clone(&criticals), Arc::clone(&log));
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if line.contains("CRITICAL") {
                    criticals.fetch_add(1, Ordering::SeqCst);
                }
                log.lock().unwrap().push(line);
            }
        });
    }

    // Every size change a dictation makes, mapped and across a remap: the
    // one-line pill, a headline that widens it and adds a line, and back.
    let steps: [(&str, &str); 8] = [
        ("recording", "Listening"),
        ("idle", ""),
        ("error", LONG),
        ("idle", ""),
        ("notice", "Focus lost"),
        ("error", LONG),
        ("recording", "Listening"),
        ("idle", ""),
    ];
    let mut failed = 0;
    for _ in 0..CYCLES {
        let before = criticals.load(Ordering::SeqCst);
        for (state, message) in steps {
            dictation::publish(&publisher, state, message);
            if state == "idle" {
                wait_until("idle unmaps the HUD", || hud_window(&conn, root).is_none());
            } else {
                wait_until("the HUD is mapped", || hud_window(&conn, root).is_some());
                std::thread::sleep(LAG * 4);
                wait_until("the HUD sits bottom-centre for its size", || {
                    hud_window(&conn, root).is_some_and(|w| centred(&conn, root, w))
                });
            }
        }
        failed += usize::from(criticals.load(Ordering::SeqCst) > before);
    }

    assert!(hud.0.try_wait().unwrap().is_none(), "myna-hud exited");
    let log = log.lock().unwrap().join("\n");
    assert_eq!(
        failed, 0,
        "{failed} of {CYCLES} cycles laid the pill out too small:\n{log}"
    );
}

fn size(conn: &RustConnection, window: Window) -> Option<(i32, i32)> {
    let geometry = conn.get_geometry(window).ok()?.reply().ok()?;
    Some((geometry.width.into(), geometry.height.into()))
}

/// The HUD's size once it sits bottom-centre, `fits`, and stays.
fn settled(
    conn: &RustConnection,
    root: Window,
    what: &str,
    fits: impl Fn(i32, i32) -> bool,
) -> (i32, i32) {
    const STEADY: usize = 5;
    let deadline = std::time::Instant::now() + support::WAIT;
    let (mut seen, mut last, mut steady) = (None, None, 0);
    while std::time::Instant::now() < deadline {
        if let Some(window) = hud_window(conn, root) {
            std::thread::sleep(LAG * 4);
            let now = size(conn, window);
            if now.is_some_and(|(w, h)| fits(w, h)) && centred(conn, root, window) {
                // Settled: the same over a few of the manager's replies.
                steady = if now == last { steady + 1 } else { 0 };
                last = now;
                if steady == STEADY {
                    return now.unwrap();
                }
                continue;
            }
            steady = 0;
            let at = conn
                .translate_coordinates(window, root, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|t| (t.dst_x, t.dst_y));
            seen = Some((now, at));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "timed out waiting for {what}: last seen (size, position) {seen:?}, last fitting size {last:?}, {steady} steady"
    );
}

/// A recording `myna-hud --host x11` on an Xvfb screen of `geometry`
/// under the late window manager, with its stderr collected.
/// Fields drop in order: the HUD goes before its bus and display.
struct DraftRig {
    hud: Hud,
    log: Arc<Mutex<Vec<String>>>,
    publisher: zbus::blocking::Connection,
    conn: RustConnection,
    root: Window,
    _headless: Headless,
    _bus: PrivateBus,
}

impl DraftRig {
    fn spawn(geometry: &str) -> Self {
        Self::spawn_holding(geometry, "")
    }

    /// With `held` already held when the HUD starts, as when it is slow to.
    fn spawn_holding(geometry: &str, held: &str) -> Self {
        let bus = PrivateBus::spawn().expect("dbus-daemon");
        let headless = Headless::spawn(geometry).expect("Xvfb");
        let (conn, screen) = x11rb::connect(Some(&headless.display)).expect("connect to Xvfb");
        let root = conn.setup().roots[screen].root;
        window_manager(&headless.display);

        let publisher = dictation::serve(&bus.address, "idle");
        if !held.is_empty() {
            dictation::publish(&publisher, "recording", "Listening");
            dictation::hold(&publisher, held, "");
        }
        let mut hud = Hud(Command::new(env!("CARGO_BIN_EXE_myna-hud"))
            .args(["--host", "x11"])
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env("DISPLAY", &headless.display)
            .env("GIO_USE_VFS", "local")
            .env("GSETTINGS_BACKEND", "memory")
            .env_remove("WAYLAND_DISPLAY")
            .env("GDK_BACKEND", "x11")
            .env_remove("GDK_SCALE")
            // The private bus has no a11y bus to hand out: GTK warns.
            .env("GTK_A11Y", "none")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn myna-hud"));
        let log = Arc::new(Mutex::new(Vec::new()));
        {
            let stderr = hud.0.stderr.take().unwrap();
            let log = Arc::clone(&log);
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    log.lock().unwrap().push(line);
                }
            });
        }
        dictation::publish(&publisher, "recording", "Listening");
        Self {
            hud,
            log,
            publisher,
            conn,
            root,
            _headless: headless,
            _bus: bus,
        }
    }

    /// The HUD is still up and logged no GTK critical or warning.
    fn assert_clean(&mut self) {
        assert!(self.hud.0.try_wait().unwrap().is_none(), "myna-hud exited");
        let log = self.log.lock().unwrap().join("\n");
        assert!(!log.contains("CRITICAL"), "{log}");
        assert!(!log.contains("Gtk-WARNING"), "{log}");
    }
}

#[test]
fn the_draft_grows_out_of_the_pill_and_back() {
    if std::env::var_os("MYNA_HUD_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_HUD_GTK_TESTS=1");
        return;
    }
    let mut rig = DraftRig::spawn("1024x768x24");
    let (conn, root, publisher) = (&rig.conn, rig.root, &rig.publisher);
    let (pill_width, pill_height) = settled(conn, root, "the pill alone", |_, _| true);

    dictation::hold(publisher, "The quick brown fox.", "jumps");
    let (_, short) = settled(conn, root, "a bubble above the pill", |_, h| {
        h > pill_height + PILL_GAP
    });

    let long = "the quick brown fox jumps over the lazy dog ".repeat(20);
    dictation::hold(publisher, &long, "");
    let (width, tall) = settled(conn, root, "a long draft wraps at the widest", |w, h| {
        w == MAX_WIDTH && h > short
    });
    assert!(width > pill_width, "the bubble is wider than the pill");
    assert!(tall > short, "a long draft wraps onto more lines");

    dictation::hold(publisher, "", "");
    // Back to the pill's size, give or take the line height GDK settles on.
    settled(conn, root, "the pill alone again", |w, h| {
        w == pill_width && (h - pill_height).abs() <= 2
    });
    rig.assert_clean();
}

/// A screen narrower than the widest bubble keeps all of it on screen.
#[test]
fn a_long_draft_wraps_within_a_narrow_screen() {
    const SCREEN: i32 = 480;
    if std::env::var_os("MYNA_HUD_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_HUD_GTK_TESTS=1");
        return;
    }
    let mut rig = DraftRig::spawn("480x800x24");
    let (conn, root, publisher) = (&rig.conn, rig.root, &rig.publisher);
    let (_, pill_height) = settled(conn, root, "the pill alone", |_, _| true);

    let long = "the quick brown fox jumps over the lazy dog ".repeat(20);
    dictation::hold(publisher, &long, "");
    settled(conn, root, "a long draft inside the screen", |w, h| {
        w == SCREEN - 2 * SCREEN_MARGIN && h > pill_height + PILL_GAP
    });
    rig.assert_clean();
}

/// A tall draft on a short screen scrolls inside the bubble: the pill stays
/// above the bottom edge, where placement would otherwise push it.
#[test]
fn a_long_draft_keeps_the_pill_on_a_short_screen() {
    const SCREEN: i32 = 300;
    if std::env::var_os("MYNA_HUD_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_HUD_GTK_TESTS=1");
        return;
    }
    let mut rig = DraftRig::spawn("1024x300x24");
    let (conn, root, publisher) = (&rig.conn, rig.root, &rig.publisher);
    let (_, pill_height) = settled(conn, root, "the pill alone", |_, _| true);

    let long = "the quick brown fox jumps over the lazy dog ".repeat(14);
    dictation::hold(publisher, &long, "");
    settled(conn, root, "a long draft above the pill", |_, h| {
        h > pill_height + PILL_GAP
    });
    let window = hud_window(conn, root).expect("the HUD is up");
    let (_, height) = size(conn, window).expect("its size");
    let at = conn
        .translate_coordinates(window, root, 0, 0)
        .unwrap()
        .reply()
        .unwrap();
    assert!(
        i32::from(at.dst_y) >= 0 && i32::from(at.dst_y) + height <= SCREEN,
        "the window spans {}..{} of a {SCREEN} px screen",
        at.dst_y,
        i32::from(at.dst_y) + height
    );
    rig.assert_clean();
}

/// A draft already held when the HUD starts: its first snapshot carries the
/// state and the draft together, and the window must still come up with room
/// for the bubble.
#[test]
fn a_draft_held_before_the_hud_starts_still_grows_the_window() {
    if std::env::var_os("MYNA_HUD_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_HUD_GTK_TESTS=1");
        return;
    }
    let mut rig = DraftRig::spawn_holding("1024x768x24", "the quick brown fox");
    let (conn, root) = (&rig.conn, rig.root);
    settled(conn, root, "the bubble above the pill", |_, h| h > 100);
    rig.assert_clean();
}
