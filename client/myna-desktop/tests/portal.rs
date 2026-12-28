//! Hermetic `GlobalShortcuts` portal test: a fake portal on a private session
//! bus binds the daemon's shortcut and drives `Activated`/`Deactivated`, and
//! the daemon's `ControlTrigger` sees the same press/release edges the
//! controller consumes.
//!
//! The real portal is a user-facing dialog and cannot run hermetically; this
//! exercises the wire contract (lazy first-use binding, quiet reattachment,
//! session token, request handles, the `BindShortcuts` payload, the signal
//! dispatch, cancellation/shutdown and the fallback paths) without it.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::used_underscore_binding,
    reason = "integration test helpers; zbus names every argument of a served method"
)]

use std::collections::HashMap;
use std::io::BufRead;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use myna_desktop::dbus::{FakeBus, PropertyValue, SharedBus};
use myna_desktop::shortcut::control::ControlTrigger;
use myna_desktop::shortcut::portal::{
    self, Binding, DESCRIPTION, PREFERRED_TRIGGER, Phase, SHORTCUT_ID, ShortcutStatus,
};
use myna_desktop::shortcut::{Trigger, TriggerEdge};
use tokio::task::JoinHandle;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant as OwnedValue, Variant as Value};

/// A session bus that exists only for this test binary, torn down on drop.
struct PrivateBus {
    child: std::process::Child,
    config: PathBuf,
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
        #[expect(unsafe_code, reason = "isolated integration test environment")]
        // SAFETY: this binary has one test, which starts the bus before
        // anything else reads the environment.
        unsafe {
            std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address);
        };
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
    /// The bind dialog stays open until the daemon closes its Request.
    HoldBind,
}

/// The `org.freedesktop.portal.Request` object at a request path. The portal
/// closes the pending dialog when the client calls `Close()`.
#[derive(Clone)]
struct FakeRequest {
    connection: zbus::Connection,
    path: String,
    closes: Arc<AtomicUsize>,
    respond_cancelled: bool,
}

#[zbus::interface(name = "org.freedesktop.portal.Request")]
impl FakeRequest {
    async fn close(&self) {
        self.closes.fetch_add(1, Ordering::SeqCst);
        if self.respond_cancelled {
            emit(
                &self.connection,
                &self.path,
                "org.freedesktop.portal.Request",
                "Response",
                &(2u32, HashMap::<String, Value<'_>>::new()),
            )
            .await;
        }
    }
}

/// The `org.freedesktop.portal.Session` object returned by `CreateSession`.
#[derive(Clone)]
struct FakeSession {
    connection: zbus::Connection,
    path: String,
    closes: Arc<AtomicUsize>,
}

#[zbus::interface(name = "org.freedesktop.portal.Session")]
impl FakeSession {
    async fn close(&self) {
        self.closes.fetch_add(1, Ordering::SeqCst);
        emit(
            &self.connection,
            &self.path,
            "org.freedesktop.portal.Session",
            "Closed",
            &(),
        )
        .await;
    }
}

#[derive(Clone)]
struct FakePortal {
    connection: zbus::Connection,
    runtime: tokio::runtime::Handle,
    seen: Arc<Mutex<Option<Seen>>>,
    mode: Arc<Mutex<Mode>>,
    /// How many sessions the daemon asked for and bindings it completed, so
    /// a test can see laziness, a single dialog, or a rebind.
    creates: Arc<AtomicUsize>,
    binds: Arc<AtomicUsize>,
    lists: Arc<AtomicUsize>,
    request_closes: Arc<AtomicUsize>,
    session_closes: Arc<AtomicUsize>,
    /// What `ListShortcuts` reports as confirmed by an earlier session.
    existing: Arc<AtomicBool>,
}

impl FakePortal {
    fn set_mode(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn set_existing(&self, existing: bool) {
        self.existing.store(existing, Ordering::SeqCst);
    }

    async fn serve_request(&self, path: &str, respond_cancelled: bool) {
        self.connection
            .object_server()
            .at(
                path,
                FakeRequest {
                    connection: self.connection.clone(),
                    path: path.to_owned(),
                    closes: Arc::clone(&self.request_closes),
                    respond_cancelled,
                },
            )
            .await
            .expect("serve a fake request object");
    }

    async fn serve_session(&self, path: &str) {
        self.connection
            .object_server()
            .at(
                path,
                FakeSession {
                    connection: self.connection.clone(),
                    path: path.to_owned(),
                    closes: Arc::clone(&self.session_closes),
                },
            )
            .await
            .expect("serve a fake session object");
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
            .session
            .clone_from(&session);
        self.serve_request(&request, false).await;
        self.serve_session(&session).await;

        let connection = self.connection.clone();
        let response_path = request.clone();
        let response = u32::from(mode == Mode::CancelCreate);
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

    async fn list_shortcuts(
        &self,
        #[zbus(header)] header: Header<'_>,
        _session_handle: ObjectPath<'_>,
        options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        self.lists.fetch_add(1, Ordering::SeqCst);
        let mode = *self.mode.lock().unwrap();
        let sender = sender(&header);
        let handle_token = string_option(&options, "handle_token");
        let request = if mode == Mode::WrongHandles {
            wrong_path(&sender, &handle_token)
        } else {
            request_path(&sender, &handle_token)
        };
        self.serve_request(&request, false).await;
        let existing = self.existing.load(Ordering::SeqCst);
        let connection = self.connection.clone();
        let response_path = request.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let mut results = HashMap::new();
            if existing {
                let mut props = HashMap::<String, Value<'_>>::new();
                props.insert("description".into(), Value::from(DESCRIPTION));
                let shortcuts = vec![(SHORTCUT_ID.to_string(), props)];
                results.insert("shortcuts".to_owned(), Value::from(shortcuts));
            }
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

    #[expect(clippy::too_many_lines, reason = "integration test scenario")]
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
        self.serve_request(&request, true).await;
        if mode == Mode::HoldBind {
            // The desktop's dialog stays open until the client closes it.
            return Ok(OwnedObjectPath::try_from(request).expect("a request path"));
        }

        let connection = self.connection.clone();
        let response_path = request.clone();
        let response = u32::from(mode == Mode::CancelBind);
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

/// Wait for `count` calls of a fake portal entry point (`CreateSession`,
/// `ListShortcuts` or `BindShortcuts`); a rebind is only visible through them.
async fn wait_for_calls(counter: &AtomicUsize, count: usize) -> bool {
    for _ in 0..500 {
        if counter.load(Ordering::SeqCst) >= count {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// A marker path under a fresh private temp directory for this test.
fn marker_in(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("myna-portal-test-{}-{tag}", std::process::id()));
    drop(std::fs::remove_dir_all(&base));
    base.join("myna-desktop").join("portal-shortcut")
}

fn fresh_marker() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::SeqCst);
    marker_in(&format!("scenario-{next}"))
}

fn spawn_portal_at(
    trigger: &ControlTrigger,
    bus: Option<SharedBus>,
    marker: PathBuf,
) -> (Binding, JoinHandle<()>) {
    let binding = Binding::new();
    let served = tokio::spawn(portal::serve_with_marker(
        trigger.poke(),
        bus,
        binding.clone(),
        Some(marker),
    ));
    (binding, served)
}

fn spawn_portal(trigger: &ControlTrigger, bus: Option<SharedBus>) -> (Binding, JoinHandle<()>) {
    spawn_portal_at(trigger, bus, fresh_marker())
}

fn write_marker_direct(path: &PathBuf) {
    assert!(std::fs::create_dir_all(path.parent().expect("marker parent")).is_ok());
    assert!(std::fs::write(path, "confirmed\n").is_ok());
    assert!(std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).is_ok());
}

async fn wait_for_marker(path: &std::path::Path, present: bool) -> bool {
    for _ in 0..500 {
        if path.exists() == present {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// The bind was refused and the portal task waits for another request.
async fn wait_until_declined(binding: &Binding) -> bool {
    let mut status = binding.watch_status();
    let declined = status.wait_for(|status| *status == ShortcutStatus::Declined);
    tokio::time::timeout(Duration::from_secs(10), declined)
        .await
        .is_ok_and(|status| status.is_ok())
}

async fn stop_portal(binding: &Binding, served: JoinHandle<()>) {
    binding.shutdown();
    tokio::time::timeout(Duration::from_secs(5), served)
        .await
        .expect("the portal task stops on shutdown")
        .expect("the portal task finishes cleanly");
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
#[expect(clippy::too_many_lines, reason = "integration test scenario")]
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
        lists: Arc::new(AtomicUsize::new(0)),
        request_closes: Arc::new(AtomicUsize::new(0)),
        session_closes: Arc::new(AtomicUsize::new(0)),
        existing: Arc::new(AtomicBool::new(false)),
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

    // Nobody set the shortcut up: the daemon leaves the portal alone, since
    // at login a call would start it before the desktop's display is there.
    // Dictation pokes never bind; setup asks explicitly.
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let binding = Binding::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let creates = fake.creates.load(Ordering::SeqCst);
    let confirmed_marker = fresh_marker();
    let served = tokio::spawn(portal::serve_with_marker(
        trigger.poke(),
        Some(shared(&fake_bus)),
        binding.clone(),
        Some(confirmed_marker.clone()),
    ));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        fake.creates.load(Ordering::SeqCst),
        creates,
        "the portal was called before anybody asked for the shortcut"
    );
    assert_eq!(binding.phase(), Phase::Idle);
    assert_ne!(
        fake_bus.property("Activation"),
        Some(PropertyValue::Str("portal".into()))
    );

    trigger.poke().poke();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("a dictation press reaches the trigger"),
        Some(TriggerEdge::Press)
    );
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds,
        "a dictation press opened the shortcut dialog"
    );
    binding.request();
    assert!(
        wait_for_calls(&fake.binds, binds + 1).await,
        "the explicit setup request did not ask the portal to bind"
    );
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
    assert_eq!(binding.phase(), Phase::Requested);
    // A repeat while the first bind is settling is not a second dialog.
    binding.request();
    binding.request();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(fake.binds.load(Ordering::SeqCst), binds + 1);
    let seen = fake.seen.lock().unwrap().clone().expect("BindShortcuts");
    assert!(
        seen.session
            .starts_with("/org/freedesktop/portal/desktop/session/")
    );
    assert_eq!(seen.shortcuts.len(), 1);
    let (id, properties) = &seen.shortcuts[0];
    assert_eq!(id, SHORTCUT_ID);
    assert_eq!(string_option(properties, "description"), DESCRIPTION);
    assert_eq!(
        string_option(properties, "preferred_trigger"),
        PREFERRED_TRIGGER
    );
    assert!(
        wait_for_marker(&confirmed_marker, true).await,
        "a confirmed BindShortcuts response did not persist the marker"
    );
    stop_portal(&binding, served).await;
    assert!(
        confirmed_marker.exists(),
        "shutdown removed the confirmed marker"
    );

    // Simulated restart after a confirmed bind with ListShortcuts empty (the
    // xdg-desktop-portal-gnome 50.0 behaviour): the daemon rebinds at startup
    // quietly, without a Toggle, and Activation becomes portal.
    fake.set_mode(Mode::Ok);
    fake.set_existing(false);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let (binding, served) =
        spawn_portal_at(&trigger, Some(shared(&fake_bus)), confirmed_marker.clone());
    assert!(
        wait_for_calls(&fake.binds, binds + 1).await,
        "confirmed marker did not trigger a startup quiet BindShortcuts"
    );
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
    assert_eq!(
        binding.phase(),
        Phase::Idle,
        "startup quiet rebind must not need a Toggle"
    );
    assert!(
        wait_for_marker(&confirmed_marker, true).await,
        "startup quiet rebind did not keep the confirmed marker"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds + 1,
        "the startup quiet rebind opened more than one BindShortcuts"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the startup-rebound shortcut reaches the trigger"),
        Some(TriggerEdge::Press)
    );
    stop_portal(&binding, served).await;

    // At login the daemon is up before the desktop has started the portal: it
    // waits for the portal to appear instead of calling it, which would start
    // it.
    connection
        .release_name("org.freedesktop.portal.Desktop")
        .await
        .expect("release the fake portal's name");
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let (binding, served) =
        spawn_portal_at(&trigger, Some(shared(&fake_bus)), confirmed_marker.clone());
    let mut status = binding.watch_status();
    let called = status.wait_for(|status| *status == ShortcutStatus::Unavailable);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), called)
            .await
            .is_err(),
        "the daemon called a portal the desktop had not started"
    );
    connection
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .expect("take the fake portal's name again");
    assert!(
        wait_for_calls(&fake.binds, binds + 1).await,
        "the confirmed shortcut was not restored when the portal appeared"
    );
    assert!(wait_for_marker(&confirmed_marker, true).await);
    stop_portal(&binding, served).await;

    // A startup quiet rebind that is cancelled falls back to control, clears
    // the marker and does not loop prompts.
    fake.set_mode(Mode::CancelBind);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let (binding, served) =
        spawn_portal_at(&trigger, Some(shared(&fake_bus)), confirmed_marker.clone());
    assert!(
        wait_until_declined(&binding).await,
        "a cancelled startup rebind must fall back, not retry"
    );
    assert_eq!(
        fake_bus.property("Activation"),
        Some(PropertyValue::Str("control".into()))
    );
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds + 1,
        "a cancelled startup rebind opened more than one BindShortcuts"
    );
    assert!(
        !confirmed_marker.exists(),
        "a cancelled startup rebind left the confirmation marker"
    );
    assert_eq!(binding.phase(), Phase::Idle);
    stop_portal(&binding, served).await;

    // A startup quiet rebind whose BindShortcuts call fails also falls back
    // control without looping prompts.
    fake.set_mode(Mode::ErrorBind);
    write_marker_direct(&confirmed_marker);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let (binding, served) =
        spawn_portal_at(&trigger, Some(shared(&fake_bus)), confirmed_marker.clone());
    assert!(
        wait_until_declined(&binding).await,
        "a failed startup rebind must fall back, not retry"
    );
    assert_eq!(
        fake_bus.property("Activation"),
        Some(PropertyValue::Str("control".into()))
    );
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds + 1,
        "a failed startup rebind opened more than one BindShortcuts"
    );
    assert!(
        !confirmed_marker.exists(),
        "a failed startup rebind left the confirmation marker"
    );
    assert_eq!(binding.phase(), Phase::Idle);
    stop_portal(&binding, served).await;

    // The marker is consumed before BindShortcuts is sent: if the portal
    // holds the startup dialog pending and the daemon restarts, the next
    // daemon starts quiet and does not stack a second dialog.
    fake.set_mode(Mode::HoldBind);
    let pending_marker = fresh_marker();
    write_marker_direct(&pending_marker);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let request_closes = fake.request_closes.load(Ordering::SeqCst);
    let session_closes = fake.session_closes.load(Ordering::SeqCst);
    let (binding, served) =
        spawn_portal_at(&trigger, Some(shared(&fake_bus)), pending_marker.clone());
    assert!(
        wait_for_calls(&fake.binds, binds + 1).await,
        "the confirmed marker did not start a quiet bind"
    );
    assert!(
        wait_for_marker(&pending_marker, false).await,
        "the marker was not consumed before the pending BindShortcuts"
    );
    stop_portal(&binding, served).await;
    assert_eq!(
        fake.request_closes.load(Ordering::SeqCst),
        request_closes + 1,
        "shutdown did not close the pending startup request"
    );
    assert_eq!(
        fake.session_closes.load(Ordering::SeqCst),
        session_closes + 1,
        "shutdown did not close the pending startup session"
    );

    fake.set_mode(Mode::Ok);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let binds = fake.binds.load(Ordering::SeqCst);
    let (binding, served) =
        spawn_portal_at(&trigger, Some(shared(&fake_bus)), pending_marker.clone());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds,
        "a daemon restarted after a pending bind stacked another dialog"
    );
    assert_ne!(
        fake_bus.property("Activation"),
        Some(PropertyValue::Str("portal".into()))
    );
    stop_portal(&binding, served).await;

    // A current portal: one poke per physical press, no repeat toggles.
    fake.set_mode(Mode::Ok);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let (binding, served) = spawn_portal(&trigger, Some(shared(&fake_bus)));
    let binds = fake.binds.load(Ordering::SeqCst);
    binding.request();
    assert!(
        wait_for_calls(&fake.binds, binds + 1).await,
        "the first use did not trigger a bind"
    );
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
    stop_portal(&binding, served).await;

    // An old portal returns handles that do not derive from the token; the
    // client must subscribe to the returned handle instead.
    fake.set_mode(Mode::WrongHandles);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let (binding, served) = spawn_portal(&trigger, Some(shared(&fake_bus)));
    binding.request();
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
    stop_portal(&binding, served).await;

    // The user cancels the dialog: stop trying, fall back to control and do
    // not mark the binding confirmed.
    fake.set_mode(Mode::CancelBind);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let cancelled_marker = fresh_marker();
    let (binding, served) =
        spawn_portal_at(&trigger, Some(shared(&fake_bus)), cancelled_marker.clone());
    binding.request();
    assert!(
        wait_until_declined(&binding).await,
        "a cancelled bind must fall back, not retry"
    );
    assert_eq!(
        fake_bus.property("Activation"),
        Some(PropertyValue::Str("control".into()))
    );
    assert!(
        !cancelled_marker.exists(),
        "a cancelled bind marked the shortcut confirmed"
    );
    // Settings asks again: the same daemon opens the dialog once more.
    let binds = fake.binds.load(Ordering::SeqCst);
    fake.set_mode(Mode::Ok);
    binding.request();
    assert!(
        wait_for_property(&fake_bus, "Activation", "portal").await
            && wait_for_marker(&cancelled_marker, true).await,
        "a request after a cancelled dialog was ignored"
    );
    assert_eq!(fake.binds.load(Ordering::SeqCst), binds + 1);
    stop_portal(&binding, served).await;

    // The bind call fails: retry with backoff, and publish control meanwhile.
    // Shutdown must wake the retry sleep, not wait it out: RETRY_START is one
    // second, so a task that slept through it would take at least that long.
    fake.set_mode(Mode::ErrorBind);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let (binding, served) = spawn_portal(&trigger, Some(shared(&fake_bus)));
    binding.request();
    assert!(wait_for_property(&fake_bus, "Activation", "control").await);
    let started = Instant::now();
    stop_portal(&binding, served).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "shutdown waited out the retry sleep: {elapsed:?}"
    );

    // The initial session request is cancelled: stop without ever claiming
    // the portal path.
    fake.set_mode(Mode::CancelCreate);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let (binding, served) = spawn_portal(&trigger, Some(shared(&fake_bus)));
    binding.request();
    assert!(
        wait_until_declined(&binding).await,
        "a cancelled session must stop trying"
    );
    assert_eq!(fake_bus.property("Activation"), None);
    assert_eq!(binding.phase(), Phase::Idle);
    stop_portal(&binding, served).await;

    // One dialog per first-use request, and a pending dialog is closed on
    // shutdown instead of being left for the next daemon to stack on.
    fake.set_mode(Mode::HoldBind);
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let (binding, served) = spawn_portal(&trigger, Some(shared(&fake_bus)));
    let binds = fake.binds.load(Ordering::SeqCst);
    let closes = fake.request_closes.load(Ordering::SeqCst);
    let session_closes = fake.session_closes.load(Ordering::SeqCst);
    binding.request();
    assert!(wait_for_calls(&fake.binds, binds + 1).await);
    for _ in 0..3 {
        binding.request();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds + 1,
        "a repeated first-use request opened another dialog"
    );
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
    stop_portal(&binding, served).await;
    assert_eq!(
        fake.request_closes.load(Ordering::SeqCst),
        closes + 1,
        "shutdown did not close the pending portal Request"
    );
    assert_eq!(
        fake.session_closes.load(Ordering::SeqCst),
        session_closes + 1,
        "shutdown did not close the portal session"
    );

    // A restarted daemon starts quiet again: no stacked bind merely because
    // it started, even while the fake portal would hold another dialog open.
    let fake_bus = FakeBus::new();
    let trigger = ControlTrigger::new();
    let (binding, served) = spawn_portal(&trigger, Some(shared(&fake_bus)));
    let binds = fake.binds.load(Ordering::SeqCst);
    let closes = fake.request_closes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds,
        "the restarted daemon opened a bind dialog on startup"
    );
    assert_ne!(
        fake_bus.property("Activation"),
        Some(PropertyValue::Str("portal".into()))
    );
    binding.request();
    assert!(wait_for_calls(&fake.binds, binds + 1).await);
    binding.request();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds + 1,
        "the restarted daemon stacked a second bind request"
    );
    stop_portal(&binding, served).await;
    assert_eq!(fake.request_closes.load(Ordering::SeqCst), closes + 1);

    // A shortcut confirmed in an earlier session is reattached quietly on a
    // later daemon start, without BindShortcuts and without a dialog. The
    // reattach also remembers the confirmed binding, and ShortcutsChanged
    // dropping the shortcut clears that marker.
    fake.set_mode(Mode::Ok);
    fake.set_existing(true);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let reattach_marker = fresh_marker();
    write_marker_direct(&reattach_marker);
    let (binding, served) =
        spawn_portal_at(&trigger, Some(shared(&fake_bus)), reattach_marker.clone());
    let lists = fake.lists.load(Ordering::SeqCst);
    let binds = fake.binds.load(Ordering::SeqCst);
    let session_closes = fake.session_closes.load(Ordering::SeqCst);
    assert!(wait_for_calls(&fake.lists, lists + 1).await);
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
    assert!(
        wait_for_marker(&reattach_marker, true).await,
        "a ListShortcuts reattach did not remember the confirmed binding"
    );
    assert_eq!(
        fake.binds.load(Ordering::SeqCst),
        binds,
        "an existing binding asked for BindShortcuts again"
    );
    let session = fake
        .seen
        .lock()
        .unwrap()
        .clone()
        .expect("a session")
        .session;
    emit(
        &fake.connection,
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.GlobalShortcuts",
        "Activated",
        &(
            ObjectPath::try_from(session.clone()).expect("a session path"),
            SHORTCUT_ID,
            1u64,
            HashMap::<String, Value>::new(),
        ),
    )
    .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("an existing binding's press reaches the trigger"),
        Some(TriggerEdge::Press)
    );
    let session_path = ObjectPath::try_from(session.clone()).expect("a session path");
    emit(
        &fake.connection,
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.GlobalShortcuts",
        "Deactivated",
        &(
            session_path.clone(),
            SHORTCUT_ID,
            2u64,
            HashMap::<String, Value>::new(),
        ),
    )
    .await;
    press_again(&fake).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), trigger.next_edge())
            .await
            .expect("the next press on the reattached session reaches the trigger"),
        Some(TriggerEdge::Release)
    );
    emit(
        &fake.connection,
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.GlobalShortcuts",
        "ShortcutsChanged",
        &(session_path, Vec::<(String, HashMap<String, Value>)>::new()),
    )
    .await;
    assert!(
        wait_for_marker(&reattach_marker, false).await,
        "ShortcutsChanged dropping dictate did not clear the marker"
    );
    stop_portal(&binding, served).await;
    assert_eq!(
        fake.session_closes.load(Ordering::SeqCst),
        session_closes + 1
    );
    fake.set_existing(false);

    // The portal closes the session while it stays on the bus, and the
    // daemon's own connection stays up: it must bind a fresh session instead
    // of waiting on a signal stream that will never speak again.
    fake.set_mode(Mode::Ok);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let (binding, served) = spawn_portal(&trigger, Some(shared(&fake_bus)));
    let binds = fake.binds.load(Ordering::SeqCst);
    binding.request();
    assert!(wait_for_calls(&fake.binds, binds + 1).await);
    assert!(wait_for_property(&fake_bus, "Activation", "portal").await);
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
    stop_portal(&binding, served).await;

    // The portal leaves the bus while the daemon's connection stays up: the
    // session dies with its owner, and the daemon must notice, fall back to
    // the control socket while it retries, and bind again once the portal
    // returns.
    fake.set_mode(Mode::Ok);
    let fake_bus = FakeBus::new();
    let mut trigger = ControlTrigger::new();
    let (binding, served) = spawn_portal(&trigger, Some(shared(&fake_bus)));
    let binds = fake.binds.load(Ordering::SeqCst);
    binding.request();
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
    stop_portal(&binding, served).await;
    cleanup_test_markers();
}

/// Remove the temporary marker directories this test created.
fn cleanup_test_markers() {
    let prefix = format!("myna-portal-test-{}-", std::process::id());
    if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
            {
                drop(std::fs::remove_dir_all(entry.path()));
            }
        }
    }
}
