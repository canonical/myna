//! How the running daemon is packaged, as the daemon says it. A daemon that
//! says nothing (one released before the `Packaging` property) or is not
//! running reads as the released provider, the only packaging that ever shipped
//! without it.

use gio::glib;
use gio::prelude::*;
use myna_core::packaging::{self, Packaging};

use crate::adapters::snap::daemon;

/// The daemon's well-known bus name (`myna-desktop/src/dbus`).
pub const DAEMON_BUS_NAME: &str = "com.canonical.Myna.Dictation";
/// Where it serves its interface of the same name.
pub const DAEMON_OBJECT_PATH: &str = "/com/canonical/Myna/Dictation";

/// The packaging `property` (the daemon's answer, if it gave one) names.
pub fn from_property(property: Option<&str>) -> Packaging {
    property
        .and_then(Packaging::from_wire)
        .unwrap_or_else(daemon::released)
}

fn get_params() -> glib::Variant {
    (DAEMON_BUS_NAME, packaging::PROPERTY).to_variant()
}

fn answer(reply: &glib::Variant) -> Option<String> {
    let boxed = reply.child_value(0);
    if !boxed.is_type(glib::VariantTy::VARIANT) {
        return None;
    }
    boxed.as_variant()?.str().map(str::to_owned)
}

/// What the daemon on `conn` says it is, if it answers: absent, or too old
/// to have the property, it is `None`. The call waits at most two seconds.
pub fn said_on(conn: &gio::DBusConnection) -> Option<String> {
    let reply = conn.call_sync(
        Some(DAEMON_BUS_NAME),
        DAEMON_OBJECT_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&get_params()),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        2000,
        None::<&gio::Cancellable>,
    );
    reply.ok().and_then(|r| answer(&r))
}

/// Ask the daemon on `conn`; the call waits at most two seconds.
pub fn read_on(conn: &gio::DBusConnection) -> Packaging {
    from_property(said_on(conn).as_deref())
}

/// Ask the daemon on the session bus, without starting it.
pub async fn read() -> Packaging {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return from_property(None);
    };
    let reply = bus
        .call_future(
            Some(DAEMON_BUS_NAME),
            DAEMON_OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&get_params()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
        )
        .await;
    from_property(reply.ok().and_then(|r| answer(&r)).as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::packaging::Kind;

    #[test]
    fn what_the_daemon_says_is_what_it_is() {
        let native = Packaging::default().to_wire();
        assert_eq!(from_property(Some(&native)).kind, Kind::Native);
    }

    #[test]
    fn a_daemon_that_says_nothing_or_nonsense_is_the_released_provider() {
        for said in [None, Some(""), Some("{\"kind\":\"nix\"}")] {
            let got = from_property(said);
            assert_eq!(got.kind, Kind::Snap, "{said:?}");
            assert_eq!(got.portal_app_id.as_deref(), Some("snap.myna"));
        }
    }

    #[test]
    fn the_reply_is_a_boxed_string() {
        let reply = ("x".to_variant(),).to_variant();
        assert_eq!(answer(&reply).as_deref(), Some("x"));
        assert_eq!(answer(&("x",).to_variant()), None);
    }
}
