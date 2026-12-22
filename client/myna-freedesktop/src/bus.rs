//! Synchronous calls to a desktop's services on the session bus, each bounded:
//! a service that hangs (`KWin` hosts kglobalaccel) must not freeze the caller.

use std::time::Duration;

use gio::glib::{self, Variant, VariantTy, prelude::ToVariant};

/// A service that does not answer in this long is as good as absent.
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// `method` of `service`, whose reply has type `reply`.
pub fn call(
    connection: &gio::DBusConnection,
    service: &str,
    path: &str,
    interface: &str,
    method: &str,
    parameters: &Variant,
    reply: &str,
) -> Result<Variant, glib::Error> {
    connection.call_sync(
        // A peer-to-peer connection has no bus to route by name.
        connection
            .flags()
            .contains(gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION)
            .then_some(service),
        path,
        interface,
        method,
        Some(parameters),
        Some(
            #[expect(
                clippy::expect_used,
                reason = "callers pass static D-Bus reply signature literals"
            )]
            VariantTy::new(reply).expect("valid type"),
        ),
        gio::DBusCallFlags::NONE,
        i32::try_from(CALL_TIMEOUT.as_millis()).unwrap_or(i32::MAX),
        gio::Cancellable::NONE,
    )
}

/// Whether the session bus has, or can start, the accessibility bus: what
/// GTK asks for first, and announcing without it segfaults. Read once.
pub fn a11y_bus_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return false;
        };
        let asks = |method: &str, args: Option<Variant>| {
            bus.call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                args.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            )
            .ok()
        };
        let owned = asks("NameHasOwner", Some(("org.a11y.Bus",).to_variant()))
            .and_then(|r| r.child_value(0).get::<bool>())
            .unwrap_or(false);
        owned
            || asks("ListActivatableNames", None)
                .and_then(|r| r.child_value(0).get::<Vec<String>>())
                .is_some_and(|names| names.iter().any(|n| n == "org.a11y.Bus"))
    })
}
