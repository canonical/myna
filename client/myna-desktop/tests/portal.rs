//! Hermetic GlobalShortcuts portal test: a fake portal on a private session
//! bus binds the daemon's shortcut and drives `Activated`/`Deactivated`, and
//! the daemon's `ControlTrigger` sees the same press/release edges the
//! controller consumes.
//!
//! The real portal is a user-facing dialog and cannot run hermetically; this
//! exercises the wire contract (session token, request handles, the
//! `BindShortcuts` payload and the signal dispatch) without it.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myna_desktop::shortcut::control::ControlTrigger;
use myna_desktop::shortcut::portal::{self, DESCRIPTION, PREFERRED_TRIGGER, SHORTCUT_ID};
use myna_desktop::shortcut::{Trigger, TriggerEdge};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

/// A session bus that exists only for this test binary, torn down on drop.
struct PrivateBus(std::process::Child);

impl PrivateBus {
    fn spawn() -> Option<Self> {
        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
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
            return None;
        }
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address);
        Some(Self(child))
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

#[derive(Clone, Debug, Default)]
struct Seen {
    session: String,
    shortcuts: Vec<(String, HashMap<String, OwnedValue>)>,
}

#[derive(Clone)]
struct FakePortal {
    connection: zbus::Connection,
    runtime: tokio::runtime::Handle,
    seen: Arc<Mutex<Option<Seen>>>,
}

#[zbus::interface(name = "org.freedesktop.portal.GlobalShortcuts")]
impl FakePortal {
    async fn create_session(
        &self,
        #[zbus(header)] header: Header<'_>,
        options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        let sender = sender(&header);
        let handle_token = string_option(&options, "handle_token");
        let session_token = string_option(&options, "session_handle_token");
        let request = request_path(&sender, &handle_token);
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
        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let mut results = HashMap::new();
            results.insert("session_handle".to_owned(), Value::from(session));
            emit(
                &connection,
                &response_path,
                "org.freedesktop.portal.Request",
                "Response",
                &(0u32, results),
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
    ) -> OwnedObjectPath {
        let sender = sender(&header);
        let handle_token = string_option(&options, "handle_token");
        let request = request_path(&sender, &handle_token);
        let session = session_handle.as_str().to_owned();
        *self.seen.lock().unwrap() = Some(Seen {
            session: session.clone(),
            shortcuts,
        });

        let connection = self.connection.clone();
        let response_path = request.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            emit(
                &connection,
                &response_path,
                "org.freedesktop.portal.Request",
                "Response",
                &(0u32, HashMap::<String, Value>::new()),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let session = ObjectPath::try_from(session).expect("a session path");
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
                        1u64,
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
                    2u64,
                    HashMap::<String, Value>::new(),
                ),
            )
            .await;
            // The next physical press, after the trigger's repeat window.
            tokio::time::sleep(Duration::from_millis(1200)).await;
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
        });
        OwnedObjectPath::try_from(request).expect("a request path")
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

fn string_option(options: &HashMap<String, OwnedValue>, key: &str) -> String {
    options
        .get(key)
        .and_then(|value| String::try_from(value.clone()).ok())
        .unwrap_or_default()
}

#[tokio::test]
async fn the_portal_binds_and_drives_the_toggle() {
    let Some(_bus) = PrivateBus::spawn() else {
        eprintln!("     (skip) no dbus-daemon to stand a private session bus on");
        return;
    };

    let connection = zbus::Connection::session().await.expect("session bus");
    let fake = FakePortal {
        connection: connection.clone(),
        runtime: tokio::runtime::Handle::current(),
        seen: Arc::new(Mutex::new(None)),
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

    let mut trigger = ControlTrigger::new();
    let served = tokio::spawn(portal::serve(trigger.poke(), None));

    let first = tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
        .await
        .expect("the first press reaches the trigger");
    assert_eq!(first, Some(TriggerEdge::Press));

    let second = tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
        .await
        .expect("the second press reaches the trigger");
    assert_eq!(second, Some(TriggerEdge::Release));

    let extra = tokio::time::timeout(Duration::from_millis(200), trigger.next_edge()).await;
    assert!(extra.is_err(), "a held key or a repeat toggled again");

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
}
