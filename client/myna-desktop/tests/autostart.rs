//! Hermetic Background-portal test: a fake portal on a private session bus
//! answers the daemon's one autostart request, granted or declined, and the
//! answer is kept so the portal is asked once.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::used_underscore_binding,
    reason = "integration test helpers; zbus names every argument of a served method"
)]

use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use myna_desktop::autostart::{Answer, Outcome, request_once_on, request_once_within};
use zbus::connection::Builder;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{OwnedObjectPath, OwnedVariant as OwnedValue, Variant as Value};

/// A session bus that exists only for this test binary, torn down on drop.
struct PrivateBus {
    child: std::process::Child,
    config: PathBuf,
    address: String,
}

impl PrivateBus {
    fn spawn() -> Option<Self> {
        let config =
            std::env::temp_dir().join(format!("myna-autostart-test-{}.conf", std::process::id()));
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
        let address = address.trim().to_owned();
        if address.is_empty() {
            drop(child.kill());
            return None;
        }
        Some(Self {
            child,
            config,
            address,
        })
    }

    async fn connect(&self) -> zbus::Connection {
        Builder::address(self.address.as_str())
            .build()
            .await
            .expect("connect to the private bus")
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
        drop(std::fs::remove_file(&self.config));
    }
}

/// What the fake portal was asked, and what it answers.
#[derive(Clone)]
struct FakeBackground {
    connection: zbus::Connection,
    runtime: tokio::runtime::Handle,
    asked: Arc<AtomicUsize>,
    options: Arc<Mutex<HashMap<String, OwnedValue>>>,
    response: Arc<Mutex<(u32, bool)>>,
}

#[zbus::interface(name = "org.freedesktop.portal.Background")]
impl FakeBackground {
    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus hands the header over by value"
    )]
    fn request_background(
        &self,
        #[zbus(header)] header: Header<'_>,
        _parent_window: String,
        options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let sender = header
            .sender()
            .map(|n| n.as_str().to_owned())
            .unwrap_or_default();
        let token = options
            .get("handle_token")
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap_or_default();
        *self.options.lock().unwrap() = options;
        let path = format!(
            "/org/freedesktop/portal/desktop/request/{}/{token}",
            sender
                .strip_prefix(':')
                .unwrap_or(&sender)
                .replace('.', "_")
        );
        let (code, autostart) = *self.response.lock().unwrap();
        let (connection, answer_path) = (self.connection.clone(), path.clone());
        self.runtime.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let results = HashMap::from([("autostart", Value::from(autostart))]);
            let emitter = SignalEmitter::new(&connection, answer_path).expect("a signal path");
            emitter
                .emit(
                    "org.freedesktop.portal.Request",
                    "Response",
                    &(code, results),
                )
                .await
                .expect("emit the response");
        });
        OwnedObjectPath::try_from(path).expect("a request path")
    }
}

fn marker(tag: &str) -> PathBuf {
    std::env::temp_dir()
        .join(format!("myna-autostart-{}-{tag}", std::process::id()))
        .join("portal-autostart")
}

#[tokio::test]
async fn the_portal_is_asked_once_and_the_answer_is_kept() {
    let Some(bus) = PrivateBus::spawn() else {
        eprintln!("     (skip) no dbus-daemon to stand a private session bus on");
        return;
    };
    let client = bus.connect().await;
    let command = vec!["myna-desktop".to_owned(), "--spawn-providers".to_owned()];

    // No portal on the bus: nothing is asked and nothing is kept.
    let nowhere = marker("none");
    assert_eq!(
        request_once_on(&client, &nowhere, &command).await,
        Outcome::NoPortal
    );
    assert!(!nowhere.exists());

    let portal = bus.connect().await;
    let fake = FakeBackground {
        connection: portal.clone(),
        runtime: tokio::runtime::Handle::current(),
        asked: Arc::new(AtomicUsize::new(0)),
        options: Arc::new(Mutex::new(HashMap::new())),
        response: Arc::new(Mutex::new((0, true))),
    };
    portal
        .object_server()
        .at("/org/freedesktop/portal/desktop", fake.clone())
        .await
        .expect("serve the fake portal");
    portal
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .expect("own the portal name");

    // Granted: the request carries the command, and the answer is kept.
    let granted = marker("granted");
    assert_eq!(
        request_once_on(&client, &granted, &command).await,
        Outcome::Answered(Answer::Granted)
    );
    assert_eq!(std::fs::read_to_string(&granted).unwrap(), "granted\n");
    {
        let options = fake.options.lock().unwrap();
        assert!(bool::try_from(options["autostart"].clone()).unwrap());
        let asked: Vec<String> = Vec::try_from(options["commandline"].clone()).unwrap();
        assert_eq!(asked, command);
    }

    // Asked again with the answer kept: the portal is not troubled.
    assert_eq!(
        request_once_on(&client, &granted, &command).await,
        Outcome::Remembered
    );
    assert_eq!(fake.asked.load(Ordering::SeqCst), 1);

    // Declined (the user said no, or the portal gave no autostart).
    *fake.response.lock().unwrap() = (1, false);
    let declined = marker("declined");
    assert_eq!(
        request_once_on(&client, &declined, &command).await,
        Outcome::Answered(Answer::Declined)
    );
    assert_eq!(std::fs::read_to_string(&declined).unwrap(), "declined\n");

    // An answer that cannot be kept is said, not lost silently.
    let unwritable = PathBuf::from("/proc/myna-autostart/portal-autostart");
    *fake.response.lock().unwrap() = (0, true);
    assert!(matches!(
        request_once_on(&client, &unwritable, &command).await,
        Outcome::Failed(_)
    ));

    for tag in ["none", "granted", "declined"] {
        drop(std::fs::remove_dir_all(marker(tag).parent().unwrap()));
    }
}

/// An unrelated interface on the portal's path, so its object server answers.
struct Other;

#[zbus::interface(name = "org.example.Other")]
impl Other {
    #[expect(clippy::unused_self, reason = "zbus serves methods on &self")]
    fn nothing(&self) {}
}

/// Xfce without xdg-desktop-portal-xapp: the portal answers on the bus but
/// no backend gives it a Background interface.
#[tokio::test]
async fn a_portal_without_background_is_said_unavailable_and_not_remembered() {
    let Some(bus) = PrivateBus::spawn() else {
        eprintln!("     (skip) no dbus-daemon to stand a private session bus on");
        return;
    };
    let client = bus.connect().await;
    let portal = bus.connect().await;
    portal
        .object_server()
        .at("/org/freedesktop/portal/desktop", Other)
        .await
        .expect("serve an unrelated interface");
    portal
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .expect("own the portal name");
    let command = vec!["myna-desktop".to_owned()];
    let marker = marker("nobackground");
    assert!(matches!(
        request_once_on(&client, &marker, &command).await,
        Outcome::Unavailable(_)
    ));
    assert!(!marker.exists(), "the next start asks again");
}

/// A portal that owns its name and never replies is not "no backend": the
/// call gives up and nothing is said about the desktop.
#[tokio::test]
async fn a_portal_that_never_replies_gives_up_without_claiming_a_missing_backend() {
    let Some(bus) = PrivateBus::spawn() else {
        eprintln!("     (skip) no dbus-daemon to stand a private session bus on");
        return;
    };
    let client = bus.connect().await;
    let silent = bus.connect().await;
    silent
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .expect("own the portal name");
    let command = vec!["myna-desktop".to_owned()];
    let marker = marker("silent");
    let outcome = request_once_within(
        &client,
        &marker,
        &command,
        std::time::Duration::from_millis(300),
    )
    .await;
    assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
    assert!(!marker.exists());
}
