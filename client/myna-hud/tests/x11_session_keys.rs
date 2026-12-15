// tests/x11_session_keys.rs - the HUD's X11 key grab, against an
// application with the focus that counts the keys it is given.
//
// Needs Xvfb, which the workshop has; it fails without it.

#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "integration test helpers"
)]

mod support;

use std::time::Duration;

use myna_hud::session_keys::X11SessionKeys;
use myna_platform::conformance::session_keys::{Fixture, run};
use myna_platform::session_keys::{Key, SessionKeys};
use support::Headless;
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, Window, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const ESCAPE: u32 = 0xff1b;

struct Desk {
    display: String,
    app: RustConnection,
    typist: RustConnection,
    root: Window,
    keycode: u8,
    received: usize,
}

fn keycode(conn: &RustConnection) -> u8 {
    keycode_of(conn, ESCAPE)
}

fn keycode_of(conn: &RustConnection, keysym: u32) -> u8 {
    let setup = conn.setup();
    let map = conn
        .get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1)
        .unwrap()
        .reply()
        .unwrap();
    let at = map
        .keysyms
        .chunks(usize::from(map.keysyms_per_keycode))
        .position(|syms| syms.contains(&keysym))
        .unwrap();
    setup.min_keycode + u8::try_from(at).unwrap()
}

impl Desk {
    fn new(display: &str) -> Self {
        let (app, screen) = RustConnection::connect(Some(display)).unwrap();
        let root = app.setup().roots[screen].root;
        let window = app.generate_id().unwrap();
        app.create_window(
            0,
            window,
            root,
            0,
            0,
            50,
            50,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().event_mask(EventMask::KEY_PRESS),
        )
        .unwrap();
        app.map_window(window).unwrap();
        app.set_input_focus(InputFocus::POINTER_ROOT, window, CURRENT_TIME)
            .unwrap();
        app.flush().unwrap();
        let (typist, _) = RustConnection::connect(Some(display)).unwrap();
        let keycode = keycode(&typist);
        Self {
            display: display.to_owned(),
            app,
            typist,
            root,
            keycode,
            received: 0,
        }
    }

    fn fake(&self, kind: u8) {
        self.typist
            .xtest_fake_input(kind, self.keycode, 0, self.root, 0, 0, 0)
            .unwrap();
    }

    /// Let the server and the backend's reader thread deal with what was typed.
    fn settle(&mut self) {
        self.typist.sync().unwrap();
        self.app.sync().unwrap();
        std::thread::sleep(Duration::from_millis(60));
        while let Some(event) = self.app.poll_for_event().unwrap() {
            if matches!(event, Event::KeyPress(_)) {
                self.received += 1;
            }
        }
    }
}

impl Fixture for Desk {
    fn setup(&mut self) -> Box<dyn SessionKeys> {
        self.settle();
        self.received = 0;
        Box::new(X11SessionKeys::new(Some(&self.display)))
    }

    fn press(&mut self, _: Key) {
        self.fake(2);
        self.fake(3);
        self.settle();
    }

    fn hold(&mut self, _: Key, repeats: usize) {
        self.fake(2);
        for _ in 0..repeats {
            self.fake(2);
        }
        self.fake(3);
        self.settle();
    }

    fn app_received(&mut self, _: Key) -> usize {
        self.settle();
        self.received
    }
}

#[test]
fn the_x11_grab_conforms() {
    let xvfb = Headless::spawn("640x480x24").expect("Xvfb");
    let mut desk = Desk::new(&xvfb.display);
    let report = run(&mut desk);
    assert_eq!(report.passed.len(), 6, "{report:?}");
}

#[test]
fn escape_is_taken_whatever_the_lock_keys_say() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let xvfb = Headless::spawn("640x480x24").expect("Xvfb");
    let mut desk = Desk::new(&xvfb.display);
    let presses = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&presses);
    let _grab = X11SessionKeys::new(Some(&desk.display))
        .grab(
            Key::Escape,
            Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();
    let caps = keycode_of(&desk.typist, 0xffe5);
    let num = keycode_of(&desk.typist, 0xff7f);
    let tap = |desk: &Desk, code: u8| {
        for kind in [2, 3] {
            desk.typist
                .xtest_fake_input(kind, code, 0, desk.root, 0, 0, 0)
                .unwrap();
        }
    };
    let escape = |desk: &mut Desk| {
        desk.press(Key::Escape);
    };
    escape(&mut desk);
    assert_eq!(presses.load(Ordering::SeqCst), 1, "no lock");
    tap(&desk, caps);
    desk.settle();
    escape(&mut desk);
    assert_eq!(presses.load(Ordering::SeqCst), 2, "Caps Lock on");
    tap(&desk, num);
    desk.settle();
    escape(&mut desk);
    assert_eq!(presses.load(Ordering::SeqCst), 3, "Caps Lock and Num Lock");
    tap(&desk, caps);
    desk.settle();
    escape(&mut desk);
    assert_eq!(presses.load(Ordering::SeqCst), 4, "Num Lock alone");
    assert_eq!(
        desk.received, 3,
        "the application heard the lock keys and no Escape"
    );
}
