//! The daemon's `TextModels`: what each connected text provider serves,
//! installed or not, followed as it changes. A daemon that is not running,
//! or too old to publish it, serves nothing.

use gio::glib;
use gio::prelude::*;
use myna_core::text_wire::Served;

const DICTATION_BUS: &str = "com.canonical.Myna.Dictation";
const DICTATION_PATH: &str = "/com/canonical/Myna/Dictation";
const PROPERTY: &str = "TextModels";

/// What the property holds, or nothing when it is absent or unreadable.
pub fn parse(json: Option<&str>) -> Vec<Served> {
    json.and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

fn read(proxy: &gio::DBusProxy) -> Vec<Served> {
    let value = proxy.cached_property(PROPERTY);
    parse(value.as_ref().and_then(|v| v.str()))
}

/// Calls `changed` on this thread's main context with what the daemon
/// serves now, then again whenever that changes or the daemon comes or
/// goes, for as long as the application runs.
pub fn follow(changed: impl Fn(Vec<Served>) + 'static) {
    glib::MainContext::default().spawn_local(async move {
        match gio::bus_get_future(gio::BusType::Session).await {
            Ok(connection) => follow_on(&connection, changed).await,
            Err(e) => glib::g_warning!(crate::LOG_DOMAIN, "{PROPERTY} not followed: {e}"),
        }
    });
}

/// [`follow`] on `connection`; never returns once it is following.
pub async fn follow_on(connection: &gio::DBusConnection, changed: impl Fn(Vec<Served>) + 'static) {
    let proxy = gio::DBusProxy::new_future(
        connection,
        gio::DBusProxyFlags::DO_NOT_AUTO_START,
        None,
        Some(DICTATION_BUS),
        DICTATION_PATH,
        DICTATION_BUS,
    )
    .await;
    let proxy = match proxy {
        Ok(proxy) => proxy,
        Err(e) => {
            return glib::g_warning!(crate::LOG_DOMAIN, "{PROPERTY} not followed: {e}");
        }
    };
    let changed = std::rc::Rc::new(changed);
    changed(read(&proxy));
    proxy.connect_local("g-properties-changed", false, {
        let changed = changed.clone();
        move |values| {
            changed(read(&values[0].get().ok()?));
            None
        }
    });
    proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| {
        changed(read(proxy));
    });
    // The proxy lives as long as this task.
    std::future::pending::<()>().await;
}

/// Ask the daemon to ask its providers again (`ScanTextModels`), so a
/// provider installed or refreshed since shows; `TextModels` follows. A
/// daemon that is not running or too old is left alone.
pub fn scan() {
    glib::MainContext::default().spawn_local(async {
        let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
            return;
        };
        let _ = connection
            .call_future(
                Some(DICTATION_BUS),
                DICTATION_PATH,
                DICTATION_BUS,
                "ScanTextModels",
                None,
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                2_000,
            )
            .await;
    });
}

/// The daemon's `State`, or none when no daemon answers.
pub async fn state() -> Option<String> {
    let connection = gio::bus_get_future(gio::BusType::Session).await.ok()?;
    let reply = connection
        .call_future(
            Some(DICTATION_BUS),
            DICTATION_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&(DICTATION_BUS, "State").to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            2_000,
        )
        .await
        .ok()?;
    reply.child_value(0).as_variant()?.str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_property_reads_as_each_providers_reply_or_nothing() {
        let json = r#"[{"snap":"myna-text","models":[{"id":"t","task":"text.cleanup","install":"model-t"}],"tasks":[{"task":"text.cleanup","label":"Tidy up speech","description":"D."}]}]"#;
        let served = parse(Some(json));
        assert_eq!(served[0].snap, "myna-text");
        assert_eq!(served[0].models[0].install.as_deref(), Some("model-t"));
        assert_eq!(served[0].tasks[0].label, "Tidy up speech");
        assert!(parse(Some("[")).is_empty());
        assert!(parse(None).is_empty());
    }
}
