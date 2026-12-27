// tests/x11_clipboard.rs - the HUD's X11 clipboard owner, read back the way
// another application reads CLIPBOARD (ICCCM ConvertSelection).
//
// Needs Xvfb, which the workshop has; it fails without it.

#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "integration test helpers"
)]

mod support;

use std::time::{Duration, Instant};

use myna_hud::clipboard::{Owner, X11Clipboard};
use myna_platform::clipboard::{Clipboard, ClipboardError};
use myna_platform::conformance::clipboard::{Fixture, run};
use support::Headless;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, Window, WindowClass};
use x11rb::rust_connection::RustConnection;
use x11rb::{CURRENT_TIME, NONE};

/// An application that pastes.
struct Reader {
    conn: RustConnection,
    window: Window,
    clipboard: u32,
    utf8: u32,
    property: u32,
}

impl Reader {
    fn connect(display: &str) -> Self {
        let (conn, screen) = RustConnection::connect(Some(display)).unwrap();
        let window = conn.generate_id().unwrap();
        let root = conn.setup().roots[screen].root;
        conn.create_window(
            0,
            window,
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
        let atom = |name: &[u8]| conn.intern_atom(false, name).unwrap().reply().unwrap().atom;
        let clipboard = atom(b"CLIPBOARD");
        let utf8 = atom(b"UTF8_STRING");
        let property = atom(b"MYNA_TEST_PASTE");
        Self {
            conn,
            window,
            clipboard,
            utf8,
            property,
        }
    }

    /// Nobody owns the clipboard.
    fn clear(&self) {
        self.conn
            .set_selection_owner(NONE, self.clipboard, CURRENT_TIME)
            .unwrap();
        self.conn.flush().unwrap();
    }

    /// Paste, with the target asked for; empty when the owner refuses.
    fn paste(&self, target: u32) -> Vec<u8> {
        self.conn
            .convert_selection(
                self.window,
                self.clipboard,
                target,
                self.property,
                CURRENT_TIME,
            )
            .unwrap();
        self.conn.flush().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.conn.poll_for_event().unwrap() {
                Some(Event::SelectionNotify(n)) => {
                    if n.property == NONE {
                        return Vec::new();
                    }
                    let got = self
                        .conn
                        .get_property(true, self.window, self.property, AtomEnum::ANY, 0, u32::MAX)
                        .unwrap()
                        .reply()
                        .unwrap();
                    return got.value;
                }
                Some(_) => {}
                None => {
                    assert!(Instant::now() < deadline, "no answer to the paste");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

struct Desk {
    display: String,
    reader: Reader,
    holder: Option<X11Clipboard>,
}

impl Fixture for Desk {
    fn setup(&mut self, before: &str) -> Box<dyn Clipboard> {
        self.reader.clear();
        self.holder = None;
        if !before.is_empty() {
            let other = X11Clipboard::connect(Some(&self.display)).unwrap();
            other.set(before).unwrap();
            self.holder = Some(other);
        }
        Box::new(X11Clipboard::connect(Some(&self.display)).unwrap())
    }

    fn contents(&mut self) -> String {
        String::from_utf8(self.reader.paste(self.reader.utf8)).unwrap()
    }
}

#[tokio::test]
async fn the_x11_owner_conforms() {
    let xvfb = Headless::spawn("640x480x24").expect("Xvfb");
    let reader = Reader::connect(&xvfb.display);
    let mut desk = Desk {
        display: xvfb.display.clone(),
        reader,
        holder: None,
    };
    let report = run(&mut desk).await;
    assert_eq!(report.passed.len(), 3);
}

#[test]
fn the_other_targets_are_answered_and_unknown_ones_refused() {
    let xvfb = Headless::spawn("640x480x24").expect("Xvfb");
    let reader = Reader::connect(&xvfb.display);
    let owner = X11Clipboard::connect(Some(&xvfb.display)).unwrap();
    owner.set("Caf\u{e9} \u{1f600}").unwrap();
    let atom = |name: &[u8]| {
        reader
            .conn
            .intern_atom(false, name)
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    assert_eq!(reader.paste(atom(b"STRING")), b"Caf\xe9 ?");
    assert_eq!(
        reader.paste(atom(b"text/plain")),
        "Caf\u{e9} \u{1f600}".as_bytes()
    );
    assert!(reader.paste(atom(b"image/png")).is_empty(), "refused");
    let targets = reader.paste(atom(b"TARGETS"));
    assert!(targets.len() >= 4 * 5, "TARGETS lists the text targets");
    // Another application takes the selection: ours forgets the text.
    let other = X11Clipboard::connect(Some(&xvfb.display)).unwrap();
    other.set("Theirs.").unwrap();
    assert_eq!(reader.paste(reader.utf8), b"Theirs.");
}

#[test]
fn a_text_is_taken_up_to_a_mebibyte_and_refused_beyond() {
    let xvfb = Headless::spawn("640x480x24").expect("Xvfb");
    let owner = X11Clipboard::connect(Some(&xvfb.display)).unwrap();
    owner.set(&"a".repeat(1 << 20)).unwrap();
    assert!(owner.set(&"a".repeat((1 << 20) + 1)).is_err());
}

/// The X server goes away and another comes up (Xwayland restarting): the
/// copy that finds the old connection dead lands on a new one, and the next
/// copy needs none.
#[test]
fn a_copy_after_the_x_server_restarted_reconnects() {
    let first = Headless::spawn("640x480x24").expect("Xvfb");
    let second = Headless::spawn("640x480x24").expect("Xvfb");
    let displays = std::cell::RefCell::new(vec![first.display.clone(), second.display.clone()]);
    let mut owner = Owner::new(|| {
        let display = displays.borrow_mut().remove(0);
        X11Clipboard::connect(Some(&display))
    });
    owner.set("one").unwrap();
    let reader = Reader::connect(&first.display);
    assert_eq!(reader.paste(reader.utf8), b"one");
    drop(reader);
    drop(first);

    let mut tried = 0;
    let landed = loop {
        match owner.set("two") {
            Ok(()) => break true,
            Err(ClipboardError::Unavailable(_)) if tried < 50 => {
                tried += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => panic!("{e}"),
        }
    };
    assert!(landed);
    let reader = Reader::connect(&second.display);
    assert_eq!(reader.paste(reader.utf8), b"two");
    owner.set("three").unwrap();
    assert_eq!(reader.paste(reader.utf8), b"three");
}
