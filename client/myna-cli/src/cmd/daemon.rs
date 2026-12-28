//! The client end of `com.canonical.Myna.Dictation` on the session bus.

use std::collections::HashMap;

use zbus::Connection;
use zbus::OwnedVariant as OwnedValue;
use zbus::names::InterfaceName;

pub(crate) const BUS_NAME: &str = "com.canonical.Myna.Dictation";
pub(crate) const OBJECT_PATH: &str = "/com/canonical/Myna/Dictation";

pub(crate) async fn connect() -> Result<Connection, zbus::Error> {
    Connection::session().await
}

/// Every published property of the running daemon.
pub(crate) async fn properties(
    connection: &Connection,
) -> Result<HashMap<String, OwnedValue>, zbus::Error> {
    let proxy = zbus::fdo::PropertiesProxy::builder(connection)
        .destination(BUS_NAME)
        .path(OBJECT_PATH)
        .build()
        .await?;
    Ok(proxy.get_all(InterfaceName::try_from(BUS_NAME)?).await?)
}

pub(crate) fn text(all: &HashMap<String, OwnedValue>, key: &str) -> String {
    all.get(key)
        .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default()
}

/// Call a method of the dictation interface that takes the given body.
pub(crate) async fn call<B>(
    connection: &Connection,
    method: &str,
    body: &B,
) -> Result<(), zbus::Error>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    connection
        .call_method(Some(BUS_NAME), OBJECT_PATH, Some(BUS_NAME), method, body)
        .await?;
    Ok(())
}
