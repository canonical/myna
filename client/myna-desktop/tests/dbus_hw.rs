//! Env-gated `com.canonical.Myna.Dictation` integration suite (`MYNA_DBUS_TESTS=1`) -
//! feature 004-gnome-shell-indicator, contracts publisher.md P13-P15 /
//! dbus-interface.md C1/C9.
//!
//! Stands the real `zbus`-backed object on a session bus and asserts a `zbus`
//! client observes `PropertiesChanged` for `State`, reads
//! `State`/`AudioRms`/`AudioPeak`, and sees name-appeared/vanished on
//! start/shutdown. Run under an isolated
//! session bus (exactly like the `IBus` suite):
//!
//! ```sh
//! MYNA_DBUS_TESTS=1 dbus-run-session -- cargo test -p myna-desktop --test dbus_hw
//! ```
//!
//! It skips cleanly when the gate is unset, so the suite compiles and runs as a
//! no-op offline; the same code runs on the desktop VM and hardware.

#![expect(clippy::panic, reason = "integration test helpers")]
#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use myna_desktop::dbus::BUS_NAME;
use myna_desktop::dbus::serve::{ServeError, ZbusBus};

/// True when the D-Bus integration suite is enabled. Unset gate → skip.
fn dbus_enabled() -> bool {
    std::env::var("MYNA_DBUS_TESTS").as_deref() == Ok("1")
}

/// How the bus this suite talks to is stood up, quoted in every "it is not
/// there" failure so the reader knows what to start.
const HOW_TO_RUN: &str = "dev/gated-tests.sh runs the suite under dbus-run-session and only then \
     sets the gate; run `make test-client-gated`";

/// The bus the gate promises. `MYNA_DBUS_TESTS=1` is a claim that a session
/// bus is reachable, so an unreachable one fails the case instead of skipping
/// it: the suite is about owning a name on a real bus, and there is nothing
/// left of it without one.
async fn require_session_bus() -> zbus::Connection {
    zbus::Connection::session().await.unwrap_or_else(|e| {
        panic!("MYNA_DBUS_TESTS=1 but no session bus answers ({e}). {HOW_TO_RUN}")
    })
}

/// Skip when the gate is unset, saying so; fail when it is set and the bus it
/// promises is not there.
macro_rules! skip_unless_dbus {
    () => {
        if !dbus_enabled() {
            // cargo attributes this to the case it came from.
            eprintln!("skipped: set MYNA_DBUS_TESTS=1 (needs a session bus)");
            return;
        }
        let _bus = require_session_bus().await;
    };
}

/// The well-known name is process-wide, so one case owns it at a time. A
/// tokio mutex, not a std one: the guard is held across the case's awaits.
static NAME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Hold the name for the rest of the case. Not `--test-threads=1`: that only
/// binds the caller who remembers it, and cargo-mutants runs a bare
/// `cargo test`, under which the singleton-lock case failed intermittently.
async fn exclusive() -> tokio::sync::MutexGuard<'static, ()> {
    NAME.lock().await
}

/// Wait out the previous case's release. `exclusive()` orders the cases, but
/// dropping a `ZbusBus` only closes its connection: the bus frees the name a
/// moment later. Serving into that window used to be a skip, and a case that
/// skips is a case that asserts nothing.
async fn name_is_free() {
    let conn = zbus::Connection::session().await.expect("session bus");
    let bus = zbus::fdo::DBusProxy::new(&conn).await.expect("bus proxy");
    let name = zbus::names::BusName::try_from(BUS_NAME).unwrap();
    for _ in 0..100 {
        if !bus
            .name_has_owner(name.clone())
            .await
            .expect("NameHasOwner")
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("{BUS_NAME} was still owned after 5 s");
}

/// The gate read both ways: unset, the suite skips and says so; set, the bus
/// it promises answers.
#[tokio::test]
async fn the_bus_the_gate_promises_answers() {
    skip_unless_dbus!();
    let conn = require_session_bus().await;
    zbus::fdo::DBusProxy::new(&conn)
        .await
        .expect("bus proxy")
        .get_id()
        .await
        .unwrap_or_else(|e| panic!("the session bus does not answer GetId ({e}). {HOW_TO_RUN}"));
}

/// The name is the daemon's singleton lock, in both directions.
///
/// The regression that motivated it: zbus's *default* request flags are
/// `AllowReplacement | ReplaceExisting | DoNotQueue`, so a later daemon
/// silently stole the indicator from a running one while the first kept the
/// hotkey. Key in one process, UI in another, and every press looking to the
/// user like nothing happened.
///
/// One test, not two: both halves need to be the sole owner of the name on the
/// session bus, and `cargo test` runs test fns concurrently in one process.
#[tokio::test]
async fn the_name_is_a_singleton_lock() {
    use zbus::fdo::RequestNameFlags;
    skip_unless_dbus!();
    let _serial = exclusive().await;
    name_is_free().await;
    let _owner = ZbusBus::serve().await.expect("first serve owns the name");

    // A second daemon is told who is already there, not quietly started.
    match ZbusBus::serve().await {
        Err(ServeError::AlreadyRunning { owner_pid }) => {
            assert_eq!(owner_pid, Some(std::process::id()));
        }
        Ok(_) => panic!("a second daemon took {BUS_NAME}"),
        Err(other) => panic!("expected AlreadyRunning, got {other}"),
    }

    // And an owner that never allows replacement cannot be stolen from,
    // however hard the second asks. zbus surfaces the bus's `Exists` reply
    // as `Error::NameTaken`.
    let steal = RequestNameFlags::AllowReplacement
        | RequestNameFlags::ReplaceExisting
        | RequestNameFlags::DoNotQueue;
    let thief = zbus::Connection::session()
        .await
        .expect("second bus connection");
    match thief.request_name_with_flags(BUS_NAME, steal).await {
        Err(zbus::Error::NameTaken) => {}
        Ok(reply) => panic!("the name was stolen: {reply:?}"),
        Err(other) => panic!("expected NameTaken, got {other}"),
    }
}

/// A minimal consumer proxy for the served interface's methods.
#[zbus::proxy(
    interface = "com.canonical.Myna.Dictation",
    default_service = "com.canonical.Myna.Dictation",
    default_path = "/com/canonical/Myna/Dictation"
)]
trait DictationMethods {
    fn toggle(&self) -> zbus::Result<()>;
    fn preview_sounds(&self, set: &str) -> zbus::Result<()>;
}

/// Myna Settings tells its refusals apart by the error name: a daemon with no
/// player says so on the wire, and an unknown set is refused before that.
#[tokio::test]
async fn preview_sounds_refuses_by_name_on_the_bus() {
    skip_unless_dbus!();
    let _serial = exclusive().await;

    name_is_free().await;
    let _owner = ZbusBus::serve().await.expect("serve owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");
    let proxy = DictationMethodsProxy::new(&conn).await.expect("proxy");

    for (set, name) in [
        ("myna", "com.canonical.Myna.Dictation.Error.NoPlayer"),
        (
            "kazoo",
            "com.canonical.Myna.Dictation.Error.UnknownSoundSet",
        ),
    ] {
        match proxy.preview_sounds(set).await {
            Err(zbus::Error::MethodError(got, _, _)) => assert_eq!(got.as_str(), name, "{set}"),
            other => panic!("{set}: expected {name}, got {other:?}"),
        }
    }
}

/// The custom shortcut's call: each `Toggle` on the wire is one poke of the
/// control trigger, so idle -> `Press`, active -> `Release`.
#[tokio::test]
async fn served_toggle_method_feeds_the_trigger() {
    use myna_orchestrator::{Trigger, TriggerEdge};

    skip_unless_dbus!();
    let _serial = exclusive().await;

    let mut trigger = myna_desktop::shortcut::control::ControlTrigger::new();
    name_is_free().await;
    let _owner = ZbusBus::serve_with(
        Some(trigger.poke()),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .await
    .expect("serve_with owns the name");

    let conn = zbus::Connection::session().await.expect("session bus");
    let proxy = DictationMethodsProxy::new(&conn).await.expect("proxy");
    let wait = std::time::Duration::from_millis(500);

    proxy.toggle().await.expect("Toggle on");
    let edge = tokio::time::timeout(wait, trigger.next_edge()).await;
    assert_eq!(edge.expect("edge"), Some(TriggerEdge::Press));
    // A Toggle sooner is the same key held down.
    tokio::time::sleep(myna_desktop::shortcut::control::REPEAT_QUIET).await;
    proxy.toggle().await.expect("Toggle off");
    let edge = tokio::time::timeout(wait, trigger.next_edge()).await;
    assert_eq!(edge.expect("edge"), Some(TriggerEdge::Release));
}

/// `Activation` is still read by Myna Settings releases that knew the portal.
#[tokio::test]
async fn the_published_activation_is_readable_on_the_bus() {
    use myna_desktop::dbus::{Bus, OBJECT_PATH, PropertyValue};

    skip_unless_dbus!();
    let _serial = exclusive().await;
    name_is_free().await;
    let mut owner = ZbusBus::serve().await.expect("serve owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");
    let properties = zbus::fdo::PropertiesProxy::builder(&conn)
        .destination(BUS_NAME)
        .unwrap()
        .path(OBJECT_PATH)
        .unwrap()
        .build()
        .await
        .expect("properties proxy");
    let interface = zbus::names::InterfaceName::try_from(BUS_NAME).unwrap();
    let read = |value: zbus::zvariant::OwnedValue| String::try_from(value).unwrap();

    let initial = properties
        .get(interface.clone(), "Activation")
        .await
        .expect("Activation is served");
    assert_eq!(read(initial), "");

    owner
        .set_property("Activation", PropertyValue::Str("control".into()))
        .await;
    let published = properties
        .get(interface, "Activation")
        .await
        .expect("Activation after publish");
    assert_eq!(read(published), "control");
}

/// Compat with the last release: every property v0.3.3 served is still
/// served, with its type, for the Settings and shell extension builds that
/// read them.
#[tokio::test]
async fn every_property_v0_3_3_served_is_still_served() {
    use myna_desktop::dbus::OBJECT_PATH;

    const RELEASED: [(&str, &str); 14] = [
        ("State", "s"),
        ("AudioRms", "d"),
        ("AudioPeak", "d"),
        ("AudioDroppedNotActive", "t"),
        ("InputOffset", "d"),
        ("InputNoiseFloor", "d"),
        ("InputSpeechLevel", "d"),
        ("InputSnr", "d"),
        ("StatusMessage", "s"),
        ("Activation", "s"),
        ("LastError", "s"),
        ("LastErrorDetail", "s"),
        ("LastErrorTime", "x"),
        ("HudStyle", "s"),
    ];
    skip_unless_dbus!();
    let _serial = exclusive().await;
    name_is_free().await;
    let _owner = ZbusBus::serve().await.expect("serve owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");
    let properties = zbus::fdo::PropertiesProxy::builder(&conn)
        .destination(BUS_NAME)
        .unwrap()
        .path(OBJECT_PATH)
        .unwrap()
        .build()
        .await
        .expect("properties proxy");
    let all = properties
        .get_all(zbus::names::InterfaceName::try_from(BUS_NAME).unwrap())
        .await
        .expect("GetAll");
    for (name, signature) in RELEASED {
        let value = all
            .get(name)
            .unwrap_or_else(|| panic!("v0.3.3 served {name}, this build does not"));
        assert_eq!(
            value.value_signature().to_string(),
            signature,
            "{name} changed type"
        );
    }
}

/// Settings, the HUD host and the shell extension read how the daemon is
/// packaged off the bus; it says what the adapters detected.
#[tokio::test]
async fn the_packaging_is_readable_on_the_bus() {
    use myna_core::packaging::Packaging;
    use myna_desktop::dbus::OBJECT_PATH;

    skip_unless_dbus!();
    let _serial = exclusive().await;
    name_is_free().await;
    let _owner = ZbusBus::serve().await.expect("serve owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");
    let properties = zbus::fdo::PropertiesProxy::builder(&conn)
        .destination(BUS_NAME)
        .unwrap()
        .path(OBJECT_PATH)
        .unwrap()
        .build()
        .await
        .expect("properties proxy");
    let interface = zbus::names::InterfaceName::try_from(BUS_NAME).unwrap();
    let wire = String::try_from(
        properties
            .get(interface, "Packaging")
            .await
            .expect("Packaging is served"),
    )
    .unwrap();
    let said = Packaging::from_wire(&wire).expect("the property is a Packaging");
    assert_eq!(&said, myna_desktop::adapters::current());
}

/// The shell extension reads how the captions look off the bus.
#[tokio::test]
async fn the_captions_look_is_readable_on_the_bus() {
    use myna_desktop::dbus::{Bus, OBJECT_PATH, PropertyValue};

    skip_unless_dbus!();
    let _serial = exclusive().await;
    name_is_free().await;
    let mut owner = ZbusBus::serve().await.expect("serve owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");
    let properties = zbus::fdo::PropertiesProxy::builder(&conn)
        .destination(BUS_NAME)
        .unwrap()
        .path(OBJECT_PATH)
        .unwrap()
        .build()
        .await
        .expect("properties proxy");
    let interface = zbus::names::InterfaceName::try_from(BUS_NAME).unwrap();
    let wire = r#"{"opacity":0.3}"#;
    let initial: String = properties
        .get(interface.clone(), "CaptionsLook")
        .await
        .expect("CaptionsLook")
        .try_into()
        .unwrap();
    assert_eq!(initial, "");
    owner
        .set_property("CaptionsLook", PropertyValue::Str(wire.into()))
        .await;
    let now: String = properties
        .get(interface.clone(), "CaptionsLook")
        .await
        .expect("CaptionsLook")
        .try_into()
        .unwrap();
    assert_eq!(now, wire);
}

/// The last error is what Settings Diagnostics reads: a publish reaches a
/// reader, all three properties together, and none before the first failure.
#[tokio::test]
async fn the_published_last_error_is_readable_on_the_bus() {
    use myna_desktop::dbus::{OBJECT_PATH, publish_last_error};

    skip_unless_dbus!();
    let _serial = exclusive().await;
    name_is_free().await;
    let mut owner = ZbusBus::serve().await.expect("serve owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");
    let properties = zbus::fdo::PropertiesProxy::builder(&conn)
        .destination(BUS_NAME)
        .unwrap()
        .path(OBJECT_PATH)
        .unwrap()
        .build()
        .await
        .expect("properties proxy");
    let interface = zbus::names::InterfaceName::try_from(BUS_NAME).unwrap();
    let text = |value: zbus::zvariant::OwnedValue| String::try_from(value).unwrap();
    let time = |value: zbus::zvariant::OwnedValue| i64::try_from(value).unwrap();

    let get = |name: &'static str| {
        let (properties, interface) = (&properties, interface.clone());
        async move { properties.get(interface, name).await.expect(name) }
    };
    assert_eq!(text(get("LastError").await), "");
    assert_eq!(text(get("LastErrorDetail").await), "");
    assert_eq!(time(get("LastErrorTime").await), 0);

    publish_last_error(&mut owner, "Model not reachable", "cannot reach backend: x").await;
    assert_eq!(text(get("LastError").await), "Model not reachable");
    assert_eq!(
        text(get("LastErrorDetail").await),
        "cannot reach backend: x"
    );
    assert!(time(get("LastErrorTime").await) > 0);
}

/// Diagnostics reads the backend warning the same way: empty until a session
/// reports one, then the published headline.
#[tokio::test]
async fn the_published_backend_warning_is_readable_on_the_bus() {
    use myna_desktop::dbus::{Bus, OBJECT_PATH, PropertyValue};

    skip_unless_dbus!();
    let _serial = exclusive().await;
    name_is_free().await;
    let mut owner = ZbusBus::serve().await.expect("serve owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");
    let properties = zbus::fdo::PropertiesProxy::builder(&conn)
        .destination(BUS_NAME)
        .unwrap()
        .path(OBJECT_PATH)
        .unwrap()
        .build()
        .await
        .expect("properties proxy");
    let interface = zbus::names::InterfaceName::try_from(BUS_NAME).unwrap();
    let read = || async {
        let value = properties
            .get(interface.clone(), "BackendWarning")
            .await
            .expect("BackendWarning");
        String::try_from(value).unwrap()
    };
    assert_eq!(read().await, "");

    owner
        .set_property(
            "BackendWarning",
            PropertyValue::Str("Using the CPU: GPU unavailable".into()),
        )
        .await;
    assert_eq!(read().await, "Using the CPU: GPU unavailable");
}

/// What the toast fallback said to the notification server, one line a call.
struct NotificationServer(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationServer {
    #[expect(
        clippy::too_many_arguments,
        reason = "matches org.freedesktop.Notifications.Notify D-Bus signature"
    )]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "matches org.freedesktop.Notifications.Notify D-Bus signature"
    )]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<String>,
        hints: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        drop((app_icon, body, actions));
        let urgency = u8::try_from(&hints["urgency"]).unwrap();
        let transient = bool::try_from(&hints["transient"]).unwrap();
        let entry = String::try_from(hints["desktop-entry"].try_clone().unwrap()).unwrap();
        self.0.lock().unwrap().push(format!(
            "{app_name} {replaces_id} {summary} urgency={urgency} transient={transient} \
             entry={entry} expire={expire_timeout}"
        ));
        7
    }

    fn close_notification(&self, id: u32) {
        self.0.lock().unwrap().push(format!("close {id}"));
    }
}

/// The fallback toast on the wire: one notification replaced in place,
/// critical for an error, closed by its id.
#[tokio::test]
async fn the_toast_is_replaced_in_place_and_closed_by_id() {
    use myna_desktop::indicator::{Indicator, IndicatorState, notify::NotifyIndicator};

    skip_unless_dbus!();
    let calls = std::sync::Arc::default();
    let _server = zbus::connection::Builder::session()
        .unwrap()
        .name("org.freedesktop.Notifications")
        .unwrap()
        .serve_at(
            "/org/freedesktop/Notifications",
            NotificationServer(std::sync::Arc::clone(&calls)),
        )
        .unwrap()
        .build()
        .await
        .expect("serve org.freedesktop.Notifications");

    let mut toast = NotifyIndicator::new();
    toast.set_state(IndicatorState::Recording).await;
    toast.set_state(IndicatorState::critical("mic gone")).await;
    toast.set_state(IndicatorState::Hidden).await;
    for _ in 0..200 {
        if calls.lock().unwrap().len() == 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    assert_eq!(
        *calls.lock().unwrap(),
        [
            "Myna 0 🎤 Dictation: listening urgency=1 transient=true entry=com.canonical.Myna.Config expire=0",
            "Myna 7 ⚠️ Dictation error urgency=2 transient=true entry=com.canonical.Myna.Config expire=0",
            "close 7",
        ]
    );
}

/// `ActiveChain` on the bus: a saved graph's id is written to the settings
/// store, an unknown one is refused, and the processing properties are
/// announced when the daemon publishes them.
#[tokio::test]
async fn the_active_chain_is_set_through_the_store_and_announced() {
    use futures_util::StreamExt;
    use myna_desktop::dbus::{Bus, OBJECT_PATH, PropertyValue};
    use myna_graphs::graphs::{Graph, Graphs};
    use std::time::Duration;

    skip_unless_dbus!();
    if std::env::var("GSETTINGS_BACKEND").as_deref() != Ok("keyfile") {
        // Without the scratch keyfile store this would write the user's own
        // settings, and without the tree's schema it has nothing to write.
        eprintln!("skipped: needs dev/gated-tests.sh's scratch settings store");
        return;
    }
    let _serial = exclusive().await;
    // The store is the gated scratch home's, with this tree's schema
    // (dev/gated-tests.sh).
    name_is_free().await;
    let mut owner = ZbusBus::serve().await.expect("serve owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");
    let properties = zbus::fdo::PropertiesProxy::builder(&conn)
        .destination(BUS_NAME)
        .unwrap()
        .path(OBJECT_PATH)
        .unwrap()
        .build()
        .await
        .expect("properties proxy");
    let interface = zbus::names::InterfaceName::try_from("com.canonical.Myna.Dictation").unwrap();

    let store = myna_settings::settings::Store::open().expect("the schema is installed");
    let saved = Graphs {
        graphs: vec![Graph::new("mine", "Mine", vec![])],
        active: None,
    };
    myna_settings::graphs::write(&saved, store.gio()).expect("a graph is saved");

    let refused = properties
        .set(interface.clone(), "ActiveChain", "nope".into())
        .await
        .expect_err("an unknown graph is refused");
    assert!(
        matches!(refused, zbus::fdo::Error::InvalidArgs(_)),
        "{refused:?}"
    );
    properties
        .set(interface.clone(), "ActiveChain", "mine".into())
        .await
        .expect("a saved graph is taken");
    assert_eq!(
        myna_settings::Settings::load().processing.active.as_deref(),
        Some("mine"),
        "written to the store, the source of truth"
    );

    let mut signals = properties
        .receive_properties_changed()
        .await
        .expect("PropertiesChanged stream");
    for (name, value) in [
        ("ActiveChain", "mine"),
        ("TextModels", "[]"),
        ("Voices", "[]"),
        ("ModelEngines", "[]"),
        ("Features", r#"{"speech":[],"diarization":false}"#),
        ("DraftText", "Held."),
    ] {
        owner
            .set_property(name, PropertyValue::Str(value.into()))
            .await;
        let announced = async {
            while let Some(signal) = signals.next().await {
                let args = signal.args().unwrap();
                if let Some(sent) = args.changed_properties().get(name) {
                    return String::try_from(sent.try_clone().unwrap()).unwrap();
                }
            }
            unreachable!("stream ended")
        };
        let sent = tokio::time::timeout(Duration::from_secs(2), announced)
            .await
            .unwrap_or_else(|_| panic!("{name} was never announced"));
        assert_eq!(sent, value);
    }
}

/// Settings' explicit request reaches the publisher without registering a HUD.
#[tokio::test]
async fn settings_can_request_fresh_model_engines() {
    skip_unless_dbus!();
    let _guard = exclusive().await;
    name_is_free().await;
    let owner = ZbusBus::serve().await.unwrap();
    let requests = owner.engine_scans();
    let connection = require_session_bus().await;
    let proxy = zbus::Proxy::new(
        &connection,
        BUS_NAME,
        myna_desktop::dbus::OBJECT_PATH,
        BUS_NAME,
    )
    .await
    .unwrap();
    proxy
        .call::<_, _, ()>("ScanModelEngines", &())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), requests.notified())
        .await
        .unwrap();
}

/// Every method the object serves, with the shape of its arguments.
const FUZZ_METHODS: [(&str, &str); 16] = [
    ("Toggle", ""),
    ("SkipStep", ""),
    ("Escape", ""),
    ("RequestShortcut", ""),
    ("ToggleSetup", "s"),
    ("TranscribeFile", "ssh"),
    ("StopFile", ""),
    ("ScanModelEngines", ""),
    ("ScanTextModels", ""),
    ("PreviewSounds", "s"),
    ("TakeClipboard", "s"),
    ("CaptionsPast", "st"),
    ("TurnOffCaptions", "s"),
    ("ClipboardOwned", "sb"),
    ("RegisterClient", ""),
    ("UnregisterClient", ""),
];

/// A call is answered, with a reply or an error, within this.
const ANSWER: std::time::Duration = std::time::Duration::from_secs(5);

/// The bodies a client may send for one argument: right, wrong and hostile.
fn fuzz_strings() -> Vec<String> {
    vec![
        String::new(),
        "a".repeat(4 << 20),
        "\u{1}\u{7f}\u{202e}\u{fffd}".repeat(1000),
        "../../../etc/passwd".into(),
        "{\"said\":[".repeat(5000),
        "%s%n%x".repeat(100),
        "\u{1f399}".repeat(100_000),
        " ".into(),
        "\n".repeat(10_000),
    ]
}

/// Call `method` with `body` and say whether the object answered. A call the
/// object cannot take is an error reply; only silence or a dead object fails.
async fn call_answers<B>(conn: &zbus::Connection, method: &str, body: &B) -> bool
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
{
    use myna_desktop::dbus::{INTERFACE, OBJECT_PATH};
    let call = conn.call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, body);
    match tokio::time::timeout(ANSWER, call).await {
        Err(_) => false,
        Ok(Err(zbus::Error::InputOutput(e))) => panic!("{method}: the connection broke: {e}"),
        Ok(_) => true,
    }
}

/// Every method gets the wrong types, then (but for the two that reach the
/// user's settings or need a descriptor) strings no client should send.
async fn send_every_method_what_it_does_not_expect(conn: &zbus::Connection) {
    use zbus::zvariant::{Array, Value};
    for (method, _) in FUZZ_METHODS {
        assert!(
            call_answers(conn, method, &(7_u32, true)).await,
            "{method}: wrong types"
        );
        assert!(
            call_answers(conn, method, &Value::from(Array::from(vec!["x"]))).await,
            "{method}: an array"
        );
        assert!(
            call_answers(conn, method, &(u64::MAX, i64::MIN, f64::NAN)).await,
            "{method}: numbers"
        );
        assert!(
            call_answers(conn, method, &()).await,
            "{method}: no arguments"
        );
        if method == "TurnOffCaptions" || method == "TranscribeFile" {
            continue;
        }
        for text in fuzz_strings() {
            assert!(
                call_answers(conn, method, &(text.as_str(),)).await,
                "{method}: a string of {} bytes",
                text.len()
            );
            assert!(
                call_answers(conn, method, &(text.as_str(), u64::MAX)).await,
                "{method}: a string and a number"
            );
            assert!(
                call_answers(conn, method, &(text.as_str(), true)).await,
                "{method}: a string and a flag"
            );
        }
    }
}

/// A megabyte for a name is refused in a few hundred bytes, and a method,
/// path or interface the object does not have is an error reply.
async fn unknown_and_oversized_calls_are_refused(conn: &zbus::Connection) {
    use myna_desktop::dbus::{INTERFACE, OBJECT_PATH};

    let long = "a".repeat(1 << 20);
    let refusal = conn
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "PreviewSounds",
            &(long.as_str(),),
        )
        .await;
    let Err(zbus::Error::MethodError(_, Some(said), _)) = refusal else {
        panic!("an unknown set is refused: {refusal:?}");
    };
    assert!(said.len() < 400, "the refusal echoed {} bytes", said.len());

    for name in ["Nope", "toggle", "Toggle\u{e9}", &"X".repeat(255)] {
        assert!(call_answers(conn, name, &()).await, "unknown method {name}");
    }
    let stranger = conn
        .call_method(Some(BUS_NAME), "/not/here", Some(INTERFACE), "Toggle", &())
        .await;
    assert!(stranger.is_err(), "an unknown path is refused");
    let other = conn
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some("org.example.Nope"),
            "Toggle",
            &(),
        )
        .await;
    assert!(other.is_err(), "an unknown interface is refused");
}

/// A client of the Dictation interface cannot panic, hang or wedge the daemon
/// with what it sends: wrong types, huge strings, unknown names, a burst of
/// toggles, a second client that vanishes mid-session. After every round the
/// object still answers and still serves `State`.
#[tokio::test]
async fn a_hostile_client_leaves_the_object_answering() {
    use myna_desktop::dbus::{INTERFACE, OBJECT_PATH};
    use myna_orchestrator::Trigger;
    use zbus::zvariant::Value;

    skip_unless_dbus!();
    let _serial = exclusive().await;

    let mut trigger = myna_desktop::shortcut::control::ControlTrigger::new();
    name_is_free().await;
    let _owner = ZbusBus::serve_with(
        Some(trigger.poke()),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .await
    .expect("serve_with owns the name");
    let conn = zbus::Connection::session().await.expect("session bus");

    send_every_method_what_it_does_not_expect(&conn).await;

    unknown_and_oversized_calls_are_refused(&conn).await;

    let props = zbus::fdo::PropertiesProxy::new(&conn, BUS_NAME, OBJECT_PATH)
        .await
        .expect("properties");
    let iface = zbus::names::InterfaceName::try_from(INTERFACE).unwrap();
    for name in ["Nope", "State", ""] {
        drop(props.get(iface.clone(), name).await);
    }
    drop(
        props
            .set(iface.clone(), "State", Value::from("recording"))
            .await,
    );
    drop(props.set(iface.clone(), "Nope", Value::from(1_u8)).await);

    let window = std::sync::Arc::new(tokio::sync::Semaphore::new(32));
    let burst: Vec<_> = (0..500)
        .map(|_| {
            let (conn, window) = (conn.clone(), std::sync::Arc::clone(&window));
            tokio::spawn(async move {
                let _slot = window.acquire().await;
                call_answers(&conn, "Toggle", &()).await
            })
        })
        .collect();
    for call in burst {
        assert!(call.await.unwrap(), "a toggle in the burst went unanswered");
    }

    let second = zbus::Connection::session().await.expect("second client");
    assert!(call_answers(&second, "RegisterClient", &()).await);
    let pending = tokio::spawn({
        let second = second.clone();
        async move {
            for _ in 0..50 {
                let _answered = call_answers(&second, "Toggle", &()).await;
            }
        }
    });
    drop(second);
    drop(pending.await);

    let proxy = DictationMethodsProxy::new(&conn).await.expect("proxy");
    proxy
        .toggle()
        .await
        .expect("the object still takes a Toggle");
    let state = props
        .get(iface, "State")
        .await
        .expect("State is still served");
    assert!(
        matches!(&*state, Value::Str(_)),
        "State is a string: {state:?}"
    );
    let edge = tokio::time::timeout(ANSWER, trigger.next_edge()).await;
    assert!(edge.expect("the trigger still hears pokes").is_some());
}

/// The control socket takes whatever connects: nothing, a flood, a megabyte of
/// bytes, binary, a hundred clients at once, a client that leaves mid-write.
/// The next honest poke still lands.
#[tokio::test]
async fn the_control_socket_survives_what_connects_to_it() {
    use myna_desktop::shortcut::control::{ControlTrigger, listen, send_toggle};
    use myna_orchestrator::{Trigger, TriggerEdge};
    use tokio::io::AsyncWriteExt;

    let mut trigger = ControlTrigger::new();
    let path = std::env::temp_dir().join(format!("myna-fuzz-ctl-{}.sock", std::process::id()));
    drop(std::fs::remove_file(&path));
    let server = tokio::spawn(listen(path.clone(), trigger.poke()));
    for _ in 0..200 {
        if path.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    drop(
        tokio::net::UnixStream::connect(&path)
            .await
            .expect("connect"),
    );
    let mut junk = tokio::net::UnixStream::connect(&path)
        .await
        .expect("connect");
    drop(junk.write_all(&vec![0xff; 1 << 20]).await);
    drop(junk);
    let mut quiet = tokio::net::UnixStream::connect(&path)
        .await
        .expect("connect");
    drop(quiet.write_all(b"toggle").await);
    drop(quiet.shutdown().await);
    let flood: Vec<_> = (0..200)
        .map(|n| {
            let path = path.clone();
            tokio::spawn(async move {
                if n % 2 == 0 {
                    drop(send_toggle(&path).await);
                } else if let Ok(mut c) = tokio::net::UnixStream::connect(&path).await {
                    drop(c.write_all(&[0, 1, 2, 3]).await);
                }
            })
        })
        .collect();
    for task in flood {
        task.await.expect("a client task");
    }

    assert!(!server.is_finished(), "the listener ended");
    trigger.discard_pending().await;
    tokio::time::sleep(myna_desktop::shortcut::control::REPEAT_FOLLOW_LATE).await;
    send_toggle(&path).await.expect("the socket still accepts");
    let edge = tokio::time::timeout(std::time::Duration::from_secs(5), trigger.next_edge()).await;
    assert_eq!(edge.expect("an edge"), Some(TriggerEdge::Press));
    server.abort();
    drop(std::fs::remove_file(&path));
}
