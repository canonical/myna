//! The daemon's `TextModels`: what each connected text provider serves,
//! installed or not, followed as it changes. A daemon that is not running,
//! or too old to publish it, serves nothing.

use gio::glib;
use gio::prelude::*;
use myna_graphs::text_wire::Served;

const DICTATION_BUS: &str = "com.canonical.Myna.Dictation";
const DICTATION_PATH: &str = "/com/canonical/Myna/Dictation";
const PROPERTY: &str = "TextModels";

/// What the property holds, or nothing when it is absent or unreadable.
pub fn parse(json: Option<&str>) -> Vec<Served> {
    json.and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

/// A string property of the daemon as the proxy last saw it.
fn property_text(proxy: &gio::DBusProxy, property: &str) -> Option<String> {
    let value = proxy.cached_property(property);
    value.as_ref().and_then(|v| v.str()).map(str::to_owned)
}

/// Calls `changed` on this thread's main context with what the daemon
/// serves now, then again whenever that changes or the daemon comes or
/// goes, for as long as the application runs.
pub fn follow(changed: impl Fn(Vec<Served>) + 'static) {
    follow_property(PROPERTY, move |json| changed(parse(json.as_deref())));
}

/// [`follow`] for any string property of the daemon: `changed` gets its text,
/// none while the daemon is away or too old to publish it.
pub fn follow_property(property: &'static str, changed: impl Fn(Option<String>) + 'static) {
    glib::MainContext::default().spawn_local(async move {
        match gio::bus_get_future(gio::BusType::Session).await {
            Ok(connection) => follow_property_on(&connection, property, changed).await,
            Err(e) => glib::g_warning!(crate::LOG_DOMAIN, "{property} not followed: {e}"),
        }
    });
}

/// [`follow`] on `connection`; never returns once it is following.
pub async fn follow_on(connection: &gio::DBusConnection, changed: impl Fn(Vec<Served>) + 'static) {
    follow_property_on(connection, PROPERTY, move |json| {
        changed(parse(json.as_deref()));
    })
    .await;
}

/// [`follow_property`] on `connection`; never returns once it is following.
pub async fn follow_property_on(
    connection: &gio::DBusConnection,
    property: &'static str,
    changed: impl Fn(Option<String>) + 'static,
) {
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
            return glib::g_warning!(crate::LOG_DOMAIN, "{property} not followed: {e}");
        }
    };
    let changed = std::rc::Rc::new(changed);
    changed(property_text(&proxy, property));
    proxy.connect_local("g-properties-changed", false, {
        let changed = std::rc::Rc::clone(&changed);
        move |values| {
            changed(property_text(&values.first()?.get().ok()?, property));
            None
        }
    });
    proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| {
        changed(property_text(proxy, property));
        if property == "ModelEngines" && proxy.name_owner().is_some() {
            let connection = proxy.connection();
            glib::MainContext::ref_thread_default().spawn_local(async move {
                scan_on(&connection).await;
            });
        }
    });
    // The proxy lives as long as this task.
    std::future::pending::<()>().await;
}

/// Ask the daemon for fresh provider models, speech engines and features.
/// Called on opening, focus and provider changes; properties follow the
/// answers. A daemon that is not running or too old is left alone.
pub fn scan() {
    glib::MainContext::default().spawn_local(async {
        let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
            return;
        };
        scan_on(&connection).await;
    });
}

/// [`scan`] on a supplied session connection.
pub async fn scan_on(connection: &gio::DBusConnection) {
    for method in ["ScanTextModels", "ScanModelEngines"] {
        drop(
            connection
                .call_future(
                    Some(DICTATION_BUS),
                    DICTATION_PATH,
                    DICTATION_BUS,
                    method,
                    None,
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    2_000,
                )
                .await,
        );
    }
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
        let json = r#"[{"provider":"myna-text","models":[{"id":"t","task":"text.cleanup","install":"model-t"}],"tasks":[{"task":"text.cleanup","label":"Tidy up speech","description":"D."}]}]"#;
        let served = parse(Some(json));
        assert_eq!(served[0].provider, "myna-text");
        assert_eq!(served[0].models[0].install.as_deref(), Some("model-t"));
        assert_eq!(served[0].tasks[0].label, "Tidy up speech");
        assert_eq!(parse(Some("[")), <[Served; 0]>::default());
        assert_eq!(parse(None), <[Served; 0]>::default());
    }
}
