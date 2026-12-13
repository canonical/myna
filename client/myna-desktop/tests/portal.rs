//! Hermetic GlobalShortcuts portal test: a fake portal on a private session
//! bus binds the daemon's shortcut and drives `Activated`/`Deactivated`, and
//! the daemon's `ControlTrigger` sees the same press/release edges the
//! controller consumes.
//!
//! The real portal is a user-facing dialog and cannot run hermetically; this
//! exercises the wire contract (session token, request handles, the
//! `BindShortcuts` payload, the signal dispatch, and the fallback paths)
//! without it.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myna_desktop::dbus::{FakeBus, PropertyValue, SharedBus};
use myna_desktop::shortcut::control::ControlTrigger;
use myna_desktop::shortcut::portal::{self, DESCRIPTION, PREFERRED_TRIGGER, SHORTCUT_ID};
use myna_desktop::shortcut::{Trigger, TriggerEdge};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

/// A session bus that exists only for this test binary, torn down on drop.
struct PrivateBus {
    child: std::process::Child,
    config: std::path::PathBuf,
}

impl PrivateBus {
    fn spawn() -> Option<Self> {
        // A bus with no service directories: the fake portal owns the name,
        // and releasing it in a test must not activate the host's real
        // xdg-desktop-portal.
        let config =
            std::env::temp_dir().join(format!("myna-portal-test-{}.conf", std::process::id()));
        std::fs::write(
            &config,
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
        )
        .ok()?;
        let mut child = std::process::Command::new("dbus-daemon")
            .args([
                "--config-file",
                config.to_str()?,
                "--nofork",
                "--print-address",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        let mut address = String::new();
        std::io::BufReader::new(child.stdout.take()?)
            .read_line(&mut address)
            .ok()?;
        let address = address.trim();
        if address.is_empty() {
            drop(child.kill());
            drop(std::fs::remove_file(&config));
            return None;
        }
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address);
        Some(Self { child, config })
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
        drop(std::fs::remove_file(&self.config));
    }
}

#[derive(Clone, Debug, Default)]
struct Seen {
    session: String,
    shortcuts: Vec<(String, HashMap<String, OwnedValue>)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// A current portal: handles derive from the caller's token.
    #[default]
    Ok,
    /// An old portal: the handles it returns are not the ones the caller
    /// derived, so the client must subscribe to the returned handle.
    WrongHandles,
    /// The user closes the initial session request.
    CancelCreate,
    /// The user cancels the shortcut dialog.
    CancelBind,
    /// The bind call itself fails (not a user cancellation).
    ErrorBind,
}

#[derive(Clone)]
struct FakePortal {
    connection: zbus::Connection,
    runtime: tokio::runtime::Handle,
    seen: Arc<Mutex<Option<Seen>>>,
    mode: Arc<Mutex<Mode>>,
    /// How many sessions the daemon asked for and bindings it completed, so
    /// a test can see a rebind after the old session ended.
    creates: Arc<AtomicUsize>,
    binds: Arc<AtomicUsize>,
}

impl FakePortal {
    fn set_mode(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }
}

#[zbus::interface(name = "org.freedesktop.portal.GlobalShortcuts")]
impl FakePortal {
    async fn create_session(
        &self,
        #[zbus(header)] header: Header<'_>,
        options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        self.creates.fetch_add(1, Ordering::SeqCst);
        let mode = *self.mode.lock().unwrap();
        let sender = sender(&header);
        let handle_token = string_option(&options, "handle_token");
        let session_token = string_option(&options, "session_handle_token");
        let request = if mode == Mode::WrongHandles {
            wrong_path(&sender, &handle_token)
        } else {
            request_path(&sender, &handle_token)
        };
        let session = format!(
            "/org/freedesktop/portal/desktop/session/{}/{}",
            path_sender(&sender),
            session_token
        );
        self.seen
            .lock()
            .unwrap()
            .get_or_insert_with(Seen::default)
            .session = session.clone();

        let connection = self.connection.clone();
        let response_path = request.clone();
        let response = if mode == Mode::CancelCreate {
            1u32
        } else {
            0u32
        };
        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let mut results = HashMap::new();
            results.insert("session_handle".to_owned(), Value::from(session));
            emit(
                &connection,
                &response_path,
                "org.freedesktop.portal.Request",
                "Response",
                &(response, results),
            )
            .await;
        });
        OwnedObjectPath::try_from(request).expect("a request path")
    }

    async fn bind_shortcuts(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: ObjectPath<'_>,
        shortcuts: Vec<(String, HashMap<String, OwnedValue>)>,
        _parent_window: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        self.binds.fetch_add(1, Ordering::SeqCst);
        let mode = *self.mode.lock().unwrap();
        if mode == Mode::ErrorBind {
            return Err(zbus::fdo::Error::Failed(
                "the fake portal cannot bind".into(),
            ));
        }
        let sender = sender(&header);
        let handle_token = string_option(&options, "handle_token");
        let request = if mode == Mode::WrongHandles {
            wrong_path(&sender, &handle_token)
        } else {
            request_path(&sender, &handle_token)
        };
        let session = session_handle.as_str().to_owned();
        *self.seen.lock().unwrap() = Some(Seen {
            session: session.clone(),
            shortcuts,
        });

        let connection = self.connection.clone();
        let response_path = request.clone();
        let response = if mode == Mode::CancelBind { 1u32 } else { 0u32 };
        let signals = matches!(mode, Mode::Ok | Mode::WrongHandles);
        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            emit(
                &connection,
                &response_path,
                "org.freedesktop.portal.Request",
                "Response",
                &(response, HashMap::<String, Value>::new()),
            )
            .await;
            if !signals {
                return;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let session = ObjectPath::try_from(session).expect("a session path");
            let other = ObjectPath::try_from(
                "/org/freedesktop/portal/desktop/session/1_0/other".to_owned(),
            )
            .expect("a session path");
            // Noise for a different session and a different shortcut.
            emit(
                &connection,
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.GlobalShortcuts",
                "Activated",
                &(
                    other.clone(),
                    SHORTCUT_ID,
                    1u64,
                    HashMap::<String, Value>::new(),
                ),
            )
            .await;
            emit(
                &connection,
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.GlobalShortcuts",
                "Activated",
                &(
                    session.clone(),
                    "other",
                    1u64,
                    HashMap::<String, Value>::new(),
                ),
            )
            .await;
            emit(
                &connection,
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.GlobalShortcuts",
                "Deactivated",
                &(other, SHORTCUT_ID, 2u64, HashMap::<String, Value>::new()),
            )
            .await;
            emit(
                &connection,
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.GlobalShortcuts",
                "Deactivated",
                &(
                    session.clone(),
                    "other",
                    2u64,
                    HashMap::<String, Value>::new(),
                ),
            )
            .await;
            // Two activations for one press: the second must not toggle.
            for _ in 0..2 {
                emit(
                    &connection,
                    "/org/freedesktop/portal/desktop",
                    "org.freedesktop.portal.GlobalShortcuts",
                    "Activated",
                    &(
                        session.clone(),
                        SHORTCUT_ID,
                        3u64,
                        HashMap::<String, Value>::new(),
                    ),
                )
                .await;
            }
            emit(
                &connection,
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.GlobalShortcuts",
                "Deactivated",
                &(
                    session.clone(),
                    SHORTCUT_ID,
                    4u64,
                    HashMap::<String, Value>::new(),
                ),
            )
            .await;
        });
        Ok(OwnedObjectPath::try_from(request).expect("a request path"))
    }
}

async fn emit(
    connection: &zbus::Connection,
    path: &str,
    interface: &str,
    signal: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
) {
    let emitter = SignalEmitter::new(connection, path).expect("a signal path");
    emitter
        .emit(interface, signal, body)
        .await
        .expect("emit a fake portal signal");
}

fn sender(header: &Header<'_>) -> String {
    header
        .sender()
        .map(|name| name.as_str().to_owned())
        .unwrap_or_default()
}

fn path_sender(sender: &str) -> String {
    sender.strip_prefix(':').unwrap_or(sender).replace('.', "_")
}

fn request_path(sender: &str, token: &str) -> String {
    format!(
        "/org/freedesktop/portal/desktop/request/{}/{}",
        path_sender(sender),
        token
    )
}

fn wrong_path(sender: &str, token: &str) -> String {
    format!(
        "/org/freedesktop/portal/desktop/request/{}/wrong_{}",
        path_sender(sender),
        token
    )
}

fn string_option(options: &HashMap<String, OwnedValue>, key: &str) -> String {
    options
        .get(key)
        .and_then(|value| String::try_from(value.clone()).ok())
        .unwrap_or_default()
}

fn shared(fake: &FakeBus) -> SharedBus {
    Arc::new(tokio::sync::Mutex::new(fake.clone()))
}

async fn wait_for_property(fake: &FakeBus, name: &str, value: &str) -> bool {
    for _ in 0..200 {
        if fake.property(name) == Some(PropertyValue::Str(value.to_owned())) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// Wait for `count` calls of a fake portal entry point (CreateSession or
/// BindShortcuts); a rebind is only visible through them.
async fn wait_for_calls(counter: &AtomicUsize, count: usize) -> bool {
    for _ in 0..500 {
        if counter.load(Ordering::SeqCst) >= count {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// Emit the next physical press after the trigger's repeat window. The test
/// drives it, rather than the fake's timer, so the edge cannot race the fake's
/// first press.
async fn press_again(fake: &FakePortal) {
    let session = fake
        .seen
        .lock()
        .unwrap()
        .clone()
        .expect("BindShortcuts")
        .session;
    let session = ObjectPath::try_from(session).expect("a session path");
    tokio::time::sleep(Duration::from_millis(900)).await;
    for _ in 0..2 {
        emit(
            &fake.connection,
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.GlobalShortcuts",
            "Activated",
            &(
                session.clone(),
                SHORTCUT_ID,
                5u64,
                HashMap::<String, Value>::new(),
            ),
        )
        .await;
    }
}

#[tokio::test]
async fn the_portal_binds_drives_and_falls_back() {
    let Some(_bus) = PrivateBus::spawn() else {
        eprintln!("     (skip) no dbus-daemon to stand a private session bus on");
        return;
    };

    let connection = zbus::Connection::session().await.expect("session bus");
    let fake = FakePortal {
        connection: connection.clone(),
        runtime: tokio::runtime::Handle::current(),
        seen: Arc::new(Mutex::new(None)),
        mode: Arc::new(Mutex::new(Mode::Ok)),
        creates: Arc::new(AtomicUsize::new(0)),
        binds: Arc::new(AtomicUsize::new(0)),
    };
    connection
        .object_server()
        .at("/org/freedesktop/portal/desktop", fake.clone())
        .await
        .expect("serve the fake portal");
    connection
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .expect("own the portal name");

    // A current portal: one poke per physical press, no repeat toggles.
    let mut trigger = ControlTrigger::new();
    let served = tokio::spawn(portal::serve(trigger.poke(), None));
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the first press reaches the trigger"),
        Some(TriggerEdge::Press)
    );
    let extra = tokio::time::timeout(Duration::from_millis(200), trigger.next_edge()).await;
    assert!(extra.is_err(), "a held key or a repeat toggled again");
    press_again(&fake).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the next press reaches the trigger"),
        Some(TriggerEdge::Release)
    );
    let seen = fake.seen.lock().unwrap().clone().expect("BindShortcuts");
    assert!(seen
        .session
        .starts_with("/org/freedesktop/portal/desktop/session/"));
    assert_eq!(seen.shortcuts.len(), 1);
    let (id, properties) = &seen.shortcuts[0];
    assert_eq!(id, SHORTCUT_ID);
    assert_eq!(string_option(properties, "description"), DESCRIPTION);
    assert_eq!(
        string_option(properties, "preferred_trigger"),
        PREFERRED_TRIGGER
    );
    served.abort();

    // An old portal returns handles that do not derive from the token; the
    // client must subscribe to the returned handle instead.
    fake.set_mode(Mode::WrongHandles);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let served = tokio::spawn(portal::serve(trigger.poke(), Some(shared(&fake_bus))));
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the wrong-handle press reaches the trigger"),
        Some(TriggerEdge::Press)
    );
    press_again(&fake).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the wrong-handle release reaches the trigger"),
        Some(TriggerEdge::Release)
    );
    served.abort();

    // The user cancels the dialog: stop trying and fall back to control.
    fake.set_mode(Mode::CancelBind);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let served = tokio::spawn(portal::serve(trigger.poke(), Some(shared(&fake_bus))));
    let ended = tokio::time::timeout(Duration::from_secs(10), served)
        .await
        .expect("a cancelled bind must fall back, not retry");
    assert!(ended.is_ok(), "the portal task should finish cleanly");
    assert_eq!(
        fake_bus.property("Activation"),
        Some(PropertyValue::Str("control".into()))
    );

    // The bind call fails: retry with backoff, and publish control meanwhile.
    fake.set_mode(Mode::ErrorBind);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let served = tokio::spawn(portal::serve(trigger.poke(), Some(shared(&fake_bus))));
    assert!(wait_for_property(&fake_bus, "Activation", "control").await);
    served.abort();

    // The initial session request is cancelled: stop without ever claiming
    // the portal path.
    fake.set_mode(Mode::CancelCreate);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let served = tokio::spawn(portal::serve(trigger.poke(), Some(shared(&fake_bus))));
    let ended = tokio::time::timeout(Duration::from_secs(10), served)
        .await
        .expect("a cancelled session must stop trying");
    assert!(ended.is_ok(), "the portal task should finish cleanly");
    assert_eq!(fake_bus.property("Activation"), None);

    // The portal closes the session while it stays on the bus, and the
    // daemon's own connection stays up: it must bind a fresh session instead
    // of waiting on a signal stream that will never speak again.
    fake.set_mode(Mode::Ok);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let served = tokio::spawn(portal::serve(trigger.poke(), Some(shared(&fake_bus))));
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
    assert!(
        wait_for_calls(&fake.binds, binds + 1).await,
        "the daemon did not bind its first session"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the first session's press reaches the trigger"),
        Some(TriggerEdge::Press)
    );
    let session = fake
        .seen
        .lock()
        .unwrap()
        .clone()
        .expect("BindShortcuts")
        .session;
    emit(
        &fake.connection,
        &session,
        "org.freedesktop.portal.Session",
        "Closed",
        &(),
    )
    .await;
    assert!(
        wait_for_calls(&fake.binds, binds + 2).await,
        "the daemon did not bind a new session after the portal closed the old one"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the new session's press reaches the trigger"),
        Some(TriggerEdge::Release),
        "the rebind did not listen to the new session"
    );
    assert_eq!(
        fake_bus.property("Activation"),
        Some(PropertyValue::Str("portal".into()))
    );
    served.abort();
    assert!(served.await.unwrap_err().is_cancelled());

    // The portal leaves the bus while the daemon's connection stays up: the
    // session dies with its owner, and the daemon must notice, fall back to
    // the control socket while it retries, and bind again once the portal
    // returns.
    fake.set_mode(Mode::Ok);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let served = tokio::spawn(portal::serve(trigger.poke(), Some(shared(&fake_bus))));
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
    assert!(
        wait_for_calls(&fake.binds, binds + 1).await,
        "the daemon did not bind before the portal left"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the bound session's press reaches the trigger"),
        Some(TriggerEdge::Press)
    );
    connection
        .release_name("org.freedesktop.portal.Desktop")
        .await
        .expect("release the fake portal's name");
    assert!(
        wait_for_property(&fake_bus, "Activation", "control").await,
        "the daemon did not notice the portal leaving"
    );
    connection
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .expect("take the fake portal's name again");
    assert!(
        wait_for_calls(&fake.binds, binds + 2).await,
        "the daemon did not bind again when the portal returned"
    );
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the rebound session's press reaches the trigger"),
        Some(TriggerEdge::Release),
        "the rebound session did not drive the trigger"
    );
    served.abort();
    assert!(served.await.unwrap_err().is_cancelled());
}
