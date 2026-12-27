// tests/x11_host_e2e.rs - `myna-hud --host x11` placing and protecting its
// own window, read back the way a window manager sees it.
//
// The real binary runs on an Xvfb of its own against a fake publisher on a
// private bus. The test is the window manager: it holds SubstructureRedirect
// on the root, so it sees every map and configure request and every EWMH
// client message, and it snapshots the window's properties at map request
// time, which is when xfwm4 decides focus and placement. A fake panel
// reserves the bottom of the screen with `_NET_WM_STRUT_PARTIAL`.
//
// Needs Xvfb and dbus-daemon, which the workshop has; it fails without them.

#![expect(clippy::panic, reason = "integration test helpers")]
#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

mod support;

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::shape::{ConnectionExt as _, SK};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux,
    EventMask, MOTION_NOTIFY_EVENT, MapState, PropMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use myna_platform::status_surface::{BOTTOM_MARGIN, Point, Rect, Size, placement};
use support::{Headless, Hud, PrivateBus, WAIT, dictation, wait_until};

const SCREEN: Size = Size {
    width: 1024,
    height: 768,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_TAKE_FOCUS,
        _NET_WM_PID,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_NOTIFICATION,
        _NET_WM_STATE,
        _NET_WM_STATE_STICKY,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_USER_TIME,
        _NET_WM_USER_TIME_WINDOW,
        _NET_WORKAREA,
        _NET_CLIENT_LIST,
        _NET_WM_STRUT_PARTIAL,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_SUPPORTED,
        _NET_SUPPORTING_WM_CHECK,
    }
}

/// What the window carried when it asked to be mapped.
#[derive(Debug)]
struct AtMap {
    window: Window,
    position: Point,
    size: Size,
    window_type: Vec<u32>,
    protocols: Vec<u32>,
    user_time: Vec<u32>,
}

#[derive(Debug)]
enum Seen {
    Map(AtMap),
    Message {
        window: Window,
        kind: u32,
        data: [u32; 5],
    },
    /// The window's input shape was set, after it was managed.
    InputShape(Window),
}

fn cardinals(conn: &RustConnection, window: Window, property: u32) -> Vec<u32> {
    conn.get_property(false, window, property, AtomEnum::ANY, 0, 1024)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(Iterator::collect))
        .unwrap_or_default()
}

fn announce_ewmh_wm(conn: &RustConnection, root: Window, atoms: &Atoms) {
    // Announced as EWMH, as xfwm4 is: GDK puts the user time on its user
    // time window only for a manager that supports one.
    let check = conn.generate_id().unwrap();
    conn.create_window(
        0,
        check,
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
    .unwrap();
    for window in [root, check] {
        conn.change_property32(
            PropMode::REPLACE,
            window,
            atoms._NET_SUPPORTING_WM_CHECK,
            AtomEnum::WINDOW,
            &[check],
        )
        .unwrap();
    }
    conn.change_property32(
        PropMode::REPLACE,
        root,
        atoms._NET_SUPPORTED,
        AtomEnum::ATOM,
        &[
            atoms._NET_WM_USER_TIME_WINDOW,
            atoms._NET_WM_USER_TIME,
            atoms._NET_WM_STATE,
            atoms._NET_WM_WINDOW_TYPE,
        ],
    )
    .unwrap();
}

fn handle_map_request(conn: &RustConnection, atoms: &Atoms, window: Window) -> Seen {
    let geometry = conn.get_geometry(window).unwrap().reply().unwrap();
    let user_time_window = cardinals(conn, window, atoms._NET_WM_USER_TIME_WINDOW)
        .first()
        .copied()
        .unwrap_or(window);
    let seen = Seen::Map(AtMap {
        window,
        position: Point {
            x: geometry.x.into(),
            y: geometry.y.into(),
        },
        size: Size {
            width: geometry.width.into(),
            height: geometry.height.into(),
        },
        window_type: cardinals(conn, window, atoms._NET_WM_WINDOW_TYPE),
        protocols: cardinals(conn, window, atoms.WM_PROTOCOLS),
        user_time: cardinals(conn, user_time_window, atoms._NET_WM_USER_TIME),
    });
    // As xfwm4 does, place a window that names no position.
    let hints = cardinals(conn, window, AtomEnum::WM_NORMAL_HINTS.into());
    if hints.first().is_none_or(|flags| flags & 5 == 0) {
        drop(conn.configure_window(window, &ConfigureWindowAux::new().x(0).y(0)));
    }
    // As xfwm4 does when it frames a client: it copies the input
    // shape to its frame only on a ShapeNotify.
    drop(conn.shape_select_input(window, true));
    drop(conn.map_window(window));
    drop(conn.flush());
    seen
}

/// A window manager that maps and configures as asked and reports what it
/// saw. Runs until the process ends.
fn window_manager(display: &str, atoms: Atoms) -> Receiver<Seen> {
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
    announce_ewmh_wm(&conn, root, &atoms);
    conn.sync().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        loop {
            let Ok(event) = conn.wait_for_event() else {
                return;
            };
            #[expect(
                clippy::wildcard_enum_match_arm,
                reason = "other X11 events are ignored by the test watcher"
            )]
            let seen = match event {
                Event::ConfigureRequest(e) => {
                    drop(conn.configure_window(
                        e.window,
                        &ConfigureWindowAux::from_configure_request(&e),
                    ));
                    drop(conn.flush());
                    continue;
                }
                Event::MapRequest(e) => handle_map_request(&conn, &atoms, e.window),
                Event::ShapeNotify(e) if e.shape_kind == SK::INPUT => {
                    Seen::InputShape(e.affected_window)
                }
                Event::ClientMessage(e) => Seen::Message {
                    window: e.window,
                    kind: e.type_,
                    data: e.data.as_data32(),
                },
                _ => continue,
            };
            if sender.send(seen).is_err() {
                return;
            }
        }
    });
    receiver
}

fn next_map(seen: &Receiver<Seen>, messages: &mut Vec<Seen>) -> AtMap {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match seen.recv_timeout(left) {
            Ok(Seen::Map(at_map)) => return at_map,
            Ok(message) => messages.push(message),
            Err(e) => panic!("the HUD never asked to be mapped: {e}"),
        }
    }
}

/// A panel window reserving `height` px along the bottom edge.
fn set_panel(conn: &RustConnection, atoms: &Atoms, root: Window, panel: Window, height: u32) {
    let strut = [
        0,
        0,
        0,
        height,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        u32::try_from(SCREEN.width).unwrap() - 1,
    ];
    conn.change_property32(
        PropMode::REPLACE,
        panel,
        atoms._NET_WM_STRUT_PARTIAL,
        AtomEnum::CARDINAL,
        &strut,
    )
    .unwrap();
    // The window manager republishes the work area when struts change.
    let area = [
        0,
        0,
        u32::try_from(SCREEN.width).unwrap(),
        u32::try_from(SCREEN.height).unwrap() - height,
    ];
    conn.change_property32(
        PropMode::REPLACE,
        root,
        atoms._NET_WORKAREA,
        AtomEnum::CARDINAL,
        &area,
    )
    .unwrap();
    conn.flush().unwrap();
}

/// Bottom-centre with `reserved` px kept clear at the bottom.
fn expected(size: Size, reserved: i32) -> Point {
    let area = Rect {
        x: 0,
        y: 0,
        width: SCREEN.width,
        height: SCREEN.height - reserved,
    };
    placement(area, size, BOTTOM_MARGIN)
}

fn current_size(conn: &RustConnection, window: Window) -> Size {
    let g = conn.get_geometry(window).unwrap().reply().unwrap();
    Size {
        width: g.width.into(),
        height: g.height.into(),
    }
}

fn root_position(conn: &RustConnection, root: Window, window: Window) -> Point {
    let at = conn
        .translate_coordinates(window, root, 0, 0)
        .unwrap()
        .reply()
        .unwrap();
    Point {
        x: at.dst_x.into(),
        y: at.dst_y.into(),
    }
}

fn create_panel_and_dock(conn: &RustConnection, root: Window, atoms: &Atoms) -> (Window, Window) {
    let panel = conn.generate_id().unwrap();
    conn.create_window(
        0,
        panel,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    // A launcher dock with no strut, autohidden below the screen edge as
    // Xubuntu's is: 49 px reserved, more than the panel's 40.
    let dock = conn.generate_id().unwrap();
    conn.create_window(
        0,
        dock,
        root,
        362,
        i16::try_from(SCREEN.height).unwrap() + 10,
        300,
        49,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    conn.change_property32(
        PropMode::REPLACE,
        dock,
        atoms._NET_WM_WINDOW_TYPE,
        AtomEnum::ATOM,
        &[atoms._NET_WM_WINDOW_TYPE_DOCK],
    )
    .unwrap();
    // Mapped before the window manager starts, so it is not asked.
    conn.map_window(dock).unwrap();
    conn.sync().unwrap();
    (panel, dock)
}

fn assert_mapped_window_contract(
    conn: &RustConnection,
    root: Window,
    atoms: &Atoms,
    pid: u32,
    first: &AtMap,
    seen: &Receiver<Seen>,
    messages: &mut Vec<Seen>,
) {
    assert_eq!(
        cardinals(conn, first.window, atoms._NET_WM_PID),
        vec![pid],
        "the mapped window is not the HUD's"
    );
    assert_eq!(
        first.window_type,
        vec![atoms._NET_WM_WINDOW_TYPE_NOTIFICATION]
    );
    assert!(!first.protocols.is_empty(), "GDK's protocols were dropped");
    assert!(
        !first.protocols.contains(&atoms.WM_TAKE_FOCUS),
        "WM_TAKE_FOCUS makes the window focusable"
    );
    assert_eq!(
        first.user_time,
        vec![0],
        "a zero user time refuses focus on map"
    );
    // The size GTK settles on once mapped. The map request carries a
    // provisional size that differs by a couple of pixels with the host's
    // fonts and theme, and the HUD places the window for the final one: wait
    // for a size that holds still and the position that goes with it.
    let last = std::cell::Cell::new((
        Size {
            width: 0,
            height: 0,
        },
        Instant::now(),
    ));
    wait_until("the mapped HUD has settled", || {
        let size = current_size(conn, first.window);
        if size != last.get().0 {
            last.set((size, Instant::now()));
        }
        last.get().1.elapsed() > Duration::from_millis(500)
            && root_position(conn, root, first.window) == expected(size, 49)
    });
    let settled = last.get().0;
    let target = expected(settled, 49);
    assert_eq!(first.position, target, "mapped away from bottom-centre");

    // After the map: input refused, sticky asked for, skip hints, no input.
    wait_until("WM_HINTS refuse input", || {
        let hints = cardinals(conn, first.window, AtomEnum::WM_HINTS.into());
        hints.len() >= 2 && hints[0] & 1 == 1 && hints[1] == 0
    });
    let state = cardinals(conn, first.window, atoms._NET_WM_STATE);
    assert!(
        state.contains(&atoms._NET_WM_STATE_SKIP_TASKBAR),
        "{state:?}"
    );
    assert!(state.contains(&atoms._NET_WM_STATE_SKIP_PAGER), "{state:?}");
    let deadline = Instant::now() + WAIT;
    while !messages.iter().any(|m| {
        matches!(m, Seen::Message { window, kind, data }
            if *window == first.window && *kind == atoms._NET_WM_STATE
                && data[0] == 1 && data[1] == atoms._NET_WM_STATE_STICKY)
    }) {
        let left = deadline.saturating_duration_since(Instant::now());
        messages.push(seen.recv_timeout(left).expect("no sticky request"));
    }
    // Reshaped once managed, or xfwm4's frame keeps taking the clicks.
    let deadline = Instant::now() + WAIT;
    while !messages
        .iter()
        .any(|m| matches!(m, Seen::InputShape(window) if *window == first.window))
    {
        let left = deadline.saturating_duration_since(Instant::now());
        messages.push(
            seen.recv_timeout(left)
                .expect("no input shape after the map"),
        );
    }
    let input = conn
        .shape_get_rectangles(first.window, SK::INPUT)
        .unwrap()
        .reply()
        .unwrap();
    assert!(input.rectangles.is_empty(), "the HUD takes pointer input");
    assert_eq!(
        conn.get_window_attributes(first.window)
            .unwrap()
            .reply()
            .unwrap()
            .map_state,
        MapState::VIEWABLE
    );
}

#[test]
fn the_hud_hosts_itself_on_x11() {
    let bus = PrivateBus::spawn().expect("dbus-daemon (the workshop installs it)");
    let headless = Headless::spawn(&format!("{}x{}x24", SCREEN.width, SCREEN.height))
        .expect("Xvfb (the workshop installs it)");

    let (conn, screen) = x11rb::connect(Some(&headless.display)).expect("connect to Xvfb");
    let root = conn.setup().roots[screen].root;
    let atoms = Atoms::new(&conn).unwrap().reply().unwrap();

    let (panel, dock) = create_panel_and_dock(&conn, root, &atoms);
    let seen = window_manager(&headless.display, atoms);
    conn.change_property32(
        PropMode::REPLACE,
        root,
        atoms._NET_CLIENT_LIST,
        AtomEnum::WINDOW,
        &[panel, dock],
    )
    .unwrap();
    set_panel(&conn, &atoms, root, panel, 40);

    let publisher = dictation::serve(&bus.address, "recording");

    let mut hud = Hud(Command::new(env!("CARGO_BIN_EXE_myna-hud"))
        .args(["--host", "x11"])
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("DISPLAY", &headless.display)
        .env("GIO_USE_VFS", "local")
        .env_remove("WAYLAND_DISPLAY")
        .env("GDK_BACKEND", "x11")
        .env_remove("GDK_SCALE")
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn myna-hud"));
    let pid = hud.0.id();

    // First map: everything a window manager decides on is already set.
    let mut messages = Vec::new();
    let first = next_map(&seen, &mut messages);
    assert_mapped_window_contract(&conn, root, &atoms, pid, &first, &seen, &mut messages);

    // A taller panel while mapped: the HUD follows the work area.
    set_panel(&conn, &atoms, root, panel, 100);
    let target = expected(current_size(&conn, first.window), 100);
    wait_until("the HUD follows the new work area", || {
        root_position(&conn, root, first.window) == target
    });

    // Idle unmaps; the next map is placed before it happens, again.
    dictation::publish(&publisher, "idle", "");
    wait_until("idle unmaps the HUD", || {
        conn.get_window_attributes(first.window)
            .unwrap()
            .reply()
            .unwrap()
            .map_state
            != MapState::VIEWABLE
    });
    set_panel(&conn, &atoms, root, panel, 60);
    dictation::publish(&publisher, "recording", "");
    let second = next_map(&seen, &mut messages);
    assert_eq!(second.window, first.window);
    assert_eq!(second.position, expected(second.size, 60));

    // Stopped as its supervisor stops it, it leaves cleanly (and, under
    // coverage, writes its profile).
    let status = hud.terminate();
    assert_eq!(status.code(), Some(0), "myna-hud exited {status}");
}

#[test]
fn the_x11_host_refuses_a_wayland_session() {
    let runtime = std::env::temp_dir().join(format!("myna-hud-x11-host-{}", std::process::id()));
    std::fs::create_dir_all(&runtime).unwrap();
    let socket = runtime.join("wayland-test");
    drop(std::fs::remove_file(&socket));
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_myna-hud"))
        .args(["--host=x11"])
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("WAYLAND_DISPLAY", "wayland-test")
        .env("DISPLAY", ":99")
        .output()
        .expect("run myna-hud");
    drop(std::fs::remove_dir_all(&runtime));

    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("needs a session of kind X11"), "{stderr}");
}

#[test]
fn an_unknown_host_is_a_usage_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_myna-hud"))
        .args(["--host", "mutter"])
        .output()
        .expect("run myna-hud");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown host mutter"));
}

/// A real device motion (XTEST), which the server reports as raw motion;
/// a warp does not.
fn move_pointer(conn: &RustConnection, root: Window, x: i16, y: i16) {
    use x11rb::protocol::xtest::ConnectionExt as _;
    conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, x, y, 0)
        .unwrap();
    conn.flush().unwrap();
}

/// Wait until `window` has held one size and one place for half a second.
/// The map request carries a provisional size and the HUD places the window
/// for the final one, so a position read at the map is for a window that
/// then moves.
fn wait_until_still(conn: &RustConnection, root: Window, window: Window) -> (Size, Point) {
    let last = std::cell::Cell::new((
        Size {
            width: 0,
            height: 0,
        },
        Point { x: 0, y: 0 },
        Instant::now(),
    ));
    wait_until("the mapped HUD holds still", || {
        let now = (
            current_size(conn, window),
            root_position(conn, root, window),
        );
        if now != (last.get().0, last.get().1) {
            last.set((now.0, now.1, Instant::now()));
        }
        last.get().2.elapsed() > Duration::from_millis(500)
    });
    (last.get().0, last.get().1)
}

/// The pill is click-through, so the host looks for the pointer over it and
/// dims the pill, as GNOME's extension does.
#[test]
fn the_x11_host_dims_the_pill_under_the_pointer() {
    let bus = PrivateBus::spawn().expect("dbus-daemon (the workshop installs it)");
    let headless = Headless::spawn(&format!("{}x{}x24", SCREEN.width, SCREEN.height))
        .expect("Xvfb (the workshop installs it)");
    let (conn, screen) = x11rb::connect(Some(&headless.display)).expect("connect to Xvfb");
    let root = conn.setup().roots[screen].root;
    let atoms = Atoms::new(&conn).unwrap().reply().unwrap();
    let seen = window_manager(&headless.display, atoms);
    let publisher = dictation::serve(&bus.address, "recording");

    let log = std::env::temp_dir().join(format!("myna-hud-hover-{}.log", std::process::id()));
    let stderr = std::fs::File::create(&log).expect("a log file");
    let mut hud = Hud(Command::new(env!("CARGO_BIN_EXE_myna-hud"))
        .args(["--host", "x11"])
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("DISPLAY", &headless.display)
        .env("GIO_USE_VFS", "local")
        .env_remove("WAYLAND_DISPLAY")
        .env("GDK_BACKEND", "x11")
        .env_remove("GDK_SCALE")
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .expect("spawn myna-hud"));

    let mut messages = Vec::new();
    let mapped = next_map(&seen, &mut messages);
    let (size, at) = wait_until_still(&conn, root, mapped.window);
    let said = |what: &str| std::fs::read_to_string(&log).is_ok_and(|text| text.contains(what));

    move_pointer(
        &conn,
        root,
        i16::try_from(at.x + size.width / 2).unwrap(),
        i16::try_from(at.y + size.height / 2).unwrap(),
    );
    wait_until("the pointer over the pill is noticed", || {
        said("pointer over the pill: true")
    });

    move_pointer(&conn, root, 5, 5);
    wait_until("the pointer leaving the pill is noticed", || {
        said("pointer over the pill: false")
    });

    // Hidden, the pill is not watched: nothing asks the server for the
    // pointer, and the pointer over where it was is not news.
    dictation::publish(&publisher, "idle", "");
    wait_until("the watch ends with the pill", || {
        said("pointer watch: off")
    });
    let heard = std::fs::read_to_string(&log)
        .unwrap()
        .matches("pointer over")
        .count();
    move_pointer(
        &conn,
        root,
        i16::try_from(at.x + size.width / 2).unwrap(),
        i16::try_from(at.y + size.height / 2).unwrap(),
    );
    std::thread::sleep(Duration::from_millis(500));
    let after = std::fs::read_to_string(&log).unwrap();
    assert_eq!(after.matches("pointer over").count(), heard, "{after}");

    let status = hud.terminate();
    assert_eq!(status.code(), Some(0), "myna-hud exited {status}");
    drop(std::fs::remove_file(&log));
}
