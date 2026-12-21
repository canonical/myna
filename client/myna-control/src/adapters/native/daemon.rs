//! What the running daemon says about the providers it is connected to, read
//! from its D-Bus properties: `Features` (who answered, with which build)
//! and `ModelEngines` (the engines a speech model offers).

use async_trait::async_trait;
use gio::glib;
use gio::prelude::*;
use myna_graphs::engines::ModelEngines;
use myna_graphs::features::Features;

use crate::daemon_packaging::{DAEMON_BUS_NAME, DAEMON_OBJECT_PATH};

const INTERFACE: &str = "org.freedesktop.DBus.Properties";
const TIMEOUT_MS: i32 = 2000;

/// The daemon's string properties.
#[async_trait(?Send)]
pub trait DaemonReads: Send + Sync {
    /// `name`'s value, none while the daemon is not running or lacks it.
    async fn property(&self, name: &str) -> Option<String>;

    /// The same, for the thread that may not wait on the main loop.
    fn property_blocking(&self, name: &str) -> Option<String>;
}

/// What the daemon serves of its connected providers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Served {
    /// The daemon is on the bus.
    pub running: bool,
    /// It has scanned its providers: until Settings asks, `Features` is
    /// empty, and so says nothing about who is connected.
    pub scanned: bool,
    pub features: Features,
    pub engines: Vec<ModelEngines>,
}

impl Served {
    pub fn parse(features: Option<&str>, engines: Option<&str>) -> Self {
        Self {
            running: features.is_some() || engines.is_some(),
            scanned: features.is_some_and(|text| !text.is_empty()),
            features: features
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default(),
            engines: engines
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default(),
        }
    }

    /// The speech providers the daemon is connected to.
    pub fn speech(&self) -> impl Iterator<Item = &str> {
        self.features.speech.iter().map(|f| f.provider.as_str())
    }
}

pub async fn read(daemon: &dyn DaemonReads) -> Served {
    let features = daemon.property("Features").await;
    let engines = daemon.property("ModelEngines").await;
    Served::parse(features.as_deref(), engines.as_deref())
}

pub fn read_blocking(daemon: &dyn DaemonReads) -> Served {
    Served::parse(
        daemon.property_blocking("Features").as_deref(),
        daemon.property_blocking("ModelEngines").as_deref(),
    )
}

/// The daemon on the session bus.
#[derive(Clone, Copy, Debug, Default)]
pub struct BusDaemon;

fn params(name: &str) -> glib::Variant {
    (DAEMON_BUS_NAME, name).to_variant()
}

fn text(reply: &glib::Variant) -> Option<String> {
    let boxed = reply.child_value(0);
    if !boxed.is_type(glib::VariantTy::VARIANT) {
        return None;
    }
    boxed.as_variant()?.str().map(str::to_owned)
}

#[async_trait(?Send)]
impl DaemonReads for BusDaemon {
    async fn property(&self, name: &str) -> Option<String> {
        let bus = gio::bus_get_future(gio::BusType::Session).await.ok()?;
        let reply = bus
            .call_future(
                Some(DAEMON_BUS_NAME),
                DAEMON_OBJECT_PATH,
                INTERFACE,
                "Get",
                Some(&params(name)),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                TIMEOUT_MS,
            )
            .await
            .ok()?;
        text(&reply)
    }

    fn property_blocking(&self, name: &str) -> Option<String> {
        let bus = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok()?;
        let reply = bus
            .call_sync(
                Some(DAEMON_BUS_NAME),
                DAEMON_OBJECT_PATH,
                INTERFACE,
                "Get",
                Some(&params(name)),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                TIMEOUT_MS,
                None::<&gio::Cancellable>,
            )
            .ok()?;
        text(&reply)
    }
}

#[cfg(test)]
pub mod fake {
    use std::collections::BTreeMap;

    use super::*;

    /// A daemon that answers from a table.
    #[derive(Debug, Default)]
    pub struct FakeDaemon(pub BTreeMap<&'static str, String>);

    #[async_trait(?Send)]
    impl DaemonReads for FakeDaemon {
        async fn property(&self, name: &str) -> Option<String> {
            self.property_blocking(name)
        }

        fn property_blocking(&self, name: &str) -> Option<String> {
            self.0.get(name).cloned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeDaemon;
    use super::*;

    #[test]
    fn a_silent_daemon_is_not_running_and_serves_nothing() {
        let served = read_blocking(&FakeDaemon::default());
        assert!(!served.running && !served.scanned);
        assert_eq!(served.speech().count(), 0);
    }

    #[test]
    fn a_daemon_that_was_not_asked_yet_serves_empty_properties() {
        let served = Served::parse(Some(""), Some(""));
        assert!(served.running);
        assert!(!served.scanned);
    }

    #[test]
    fn what_the_daemon_serves_is_read_and_a_garbled_answer_is_empty() {
        let features = r#"{"speech":[{"provider":"myna-whisper","answered":true},
            {"provider":"myna-parakeet"}],"diarization":false}"#;
        let engines = r#"[{"provider":"myna-parakeet","models":["cpu","gpu"]}]"#;
        let served = Served::parse(Some(features), Some(engines));
        assert!(served.running);
        assert_eq!(
            served.speech().collect::<Vec<_>>(),
            ["myna-whisper", "myna-parakeet"]
        );
        assert_eq!(served.engines[0].provider, "myna-parakeet");
        let garbled = Served::parse(Some("not json"), Some("{"));
        assert!(garbled.running && garbled.scanned);
        assert_eq!(garbled.speech().count(), 0);
        assert_eq!(garbled.engines, []);
    }
}
