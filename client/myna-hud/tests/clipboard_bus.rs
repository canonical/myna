// tests/clipboard_bus.rs - the HUD's clipboard owner as the daemon uses it:
// ClipboardRequest on the bus -> TakeClipboard -> the selection -> ClipboardOwned.
//
// A stand-in daemon on a private bus publishes request ids the way the real
// one does; what is read back is what another application would paste. Then
// the daemon goes and a new one takes the name, as in a snap refresh.
//
// Needs Xvfb and dbus-daemon, which the workshop has; it fails without them.

#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use support::{Headless, PrivateBus, wait_until};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, Window, WindowClass};
use x11rb::rust_connection::RustConnection;
use x11rb::{CURRENT_TIME, NONE};

const BUS_NAME: &str = "com.canonical.Myna.Dictation";
const PATH: &str = "/com/canonical/Myna/Dictation";

#[derive(Default)]
struct Log {
    texts: std::collections::HashMap<String, String>,
    taken: Vec<String>,
    owned: Vec<(String, bool)>,
}

struct Daemon {
    request: String,
    log: Arc<Mutex<Log>>,
}

#[zbus::interface(name = "com.canonical.Myna.Dictation")]
impl Daemon {
    #[zbus(property)]
    fn clipboard_request(&self) -> String {
        self.request.clone()
    }

    fn take_clipboard(&self, id: &str) -> zbus::fdo::Result<String> {
        let mut log = self.log.lock().unwrap();
        log.taken.push(id.to_owned());
        log.texts
            .remove(id)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs("no request".into()))
    }

    fn clipboard_owned(&self, id: &str, ok: bool) {
        self.log.lock().unwrap().owned.push((id.to_owned(), ok));
    }
}

fn serve(address: &str, log: &Arc<Mutex<Log>>) -> zbus::Connection {
    zbus::block_on(
        zbus::connection::Builder::address(address)
            .name(BUS_NAME)
            .serve_at(
                PATH,
                Daemon {
                    request: String::new(),
                    log: Arc::clone(log),
                },
            )
            .build(),
    )
    .expect("publish the daemon")
}

fn request(connection: &zbus::Connection, log: &Arc<Mutex<Log>>, id: &str, text: &str) {
    log.lock().unwrap().texts.insert(id.into(), text.into());
    zbus::block_on(async {
        let iface = connection
            .object_server()
            .interface::<_, Daemon>(PATH)
            .await
            .unwrap();
        iface.get_mut().await.request = id.into();
        let emitter = iface.signal_emitter();
        iface
            .get()
            .await
            .clipboard_request_changed(emitter)
            .await
            .unwrap();
    });
}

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

#[test]
fn a_request_sets_the_selection_and_a_restarted_daemons_does_too() {
    let (Some(bus), Some(xvfb)) = (PrivateBus::spawn(), Headless::spawn("640x480x24")) else {
        panic!("needs dbus-daemon and Xvfb");
    };
    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: the only test in this binary, before any thread reads the environment.
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address);
    }
    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: as above.
    unsafe {
        std::env::set_var("DISPLAY", &xvfb.display);
    }
    let reader = Reader::connect(&xvfb.display);
    let log = Arc::new(Mutex::default());
    let daemon = serve(&bus.address, &log);
    myna_hud::clipboard::hosted::spawn();
    std::thread::sleep(Duration::from_millis(500));

    request(&daemon, &log, "a", "First, with caf\u{e9}.");
    wait_until("the first answer", || !log.lock().unwrap().owned.is_empty());
    assert_eq!(
        String::from_utf8(reader.paste(reader.utf8)).unwrap(),
        "First, with caf\u{e9}."
    );
    assert_eq!(log.lock().unwrap().owned[0], ("a".to_owned(), true));

    drop(daemon);
    std::thread::sleep(Duration::from_millis(300));
    let again = serve(&bus.address, &log);
    std::thread::sleep(Duration::from_millis(300));
    request(&again, &log, "b", "After the restart.");
    wait_until("the answer after the restart", || {
        log.lock().unwrap().owned.len() >= 2
    });
    assert_eq!(
        String::from_utf8(reader.paste(reader.utf8)).unwrap(),
        "After the restart."
    );
    assert_eq!(
        log.lock()
            .unwrap()
            .taken
            .iter()
            .filter(|id| *id == "b")
            .count(),
        1
    );
}
