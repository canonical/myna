//! Where a step's secret (an API key) is kept: the user's keyring, through
//! the freedesktop Secret Service on the session bus, the same service
//! libsecret speaks to. Settings writes it; it never reaches the keyfile or
//! a graph. Items carry the attributes `xdg:schema`, `setup`, `task` and
//! `key`, so the daemon looks them up by what they are for. A locked keyring
//! is not prompted for here: the write fails and the page says so.

// The tests keep to the in-memory store, so the real one reads as unused.
#![cfg_attr(
    test,
    expect(
        dead_code,
        reason = "unit tests use the in-memory SecretStore instead of libsecret"
    )
)]

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use glib::variant::ObjectPath;
use gtk4::glib;

use crate::step_options::{SecretId, SecretStore};

pub(crate) const SCHEMA: &str = "com.canonical.Myna.StepSecret";

const SERVICE: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const TIMEOUT: Duration = Duration::from_secs(5);

/// The attributes an item is found by.
pub(crate) fn attributes(id: &SecretId) -> HashMap<String, String> {
    HashMap::from([
        ("xdg:schema".to_owned(), SCHEMA.to_owned()),
        ("setup".to_owned(), id.setup.clone()),
        ("task".to_owned(), id.task.clone()),
        ("key".to_owned(), id.key.clone()),
    ])
}

pub(crate) struct Keyring;

#[cfg(not(test))]
pub(crate) fn keyring() -> Rc<dyn SecretStore> {
    Rc::new(Keyring)
}

/// Tests never reach for the real keyring.
#[cfg(test)]
pub(crate) fn keyring() -> Rc<dyn SecretStore> {
    Rc::new(tests::Memory::default())
}

fn call(
    bus: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<&glib::Variant>,
) -> Result<glib::Variant, String> {
    bus.call_sync(
        Some(SERVICE),
        path,
        interface,
        method,
        args,
        None,
        gio::DBusCallFlags::NONE,
        i32::try_from(TIMEOUT.as_millis()).unwrap_or(5000),
        gio::Cancellable::NONE,
    )
    .map_err(|e| e.message().to_owned())
}

fn session(bus: &gio::DBusConnection) -> Result<String, String> {
    let args = ("plain", "".to_variant()).to_variant();
    let reply = call(
        bus,
        ROOT,
        "org.freedesktop.Secret.Service",
        "OpenSession",
        Some(&args),
    )?;
    let (_, path): (glib::Variant, ObjectPath) = reply.get().ok_or("unreadable session")?;
    Ok(path.to_string())
}

fn find(bus: &gio::DBusConnection, id: &SecretId) -> Result<Vec<String>, String> {
    let args = (attributes(id),).to_variant();
    let reply = call(
        bus,
        ROOT,
        "org.freedesktop.Secret.Service",
        "SearchItems",
        Some(&args),
    )?;
    let (unlocked, locked): (Vec<ObjectPath>, Vec<ObjectPath>) =
        reply.get().ok_or("unreadable answer")?;
    Ok(unlocked
        .into_iter()
        .chain(locked)
        .map(|p| p.to_string())
        .collect())
}

fn bus() -> Result<gio::DBusConnection, String> {
    gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| e.message().to_owned())
}

impl SecretStore for Keyring {
    fn is_set(&self, id: &SecretId) -> bool {
        bus()
            .and_then(|bus| find(&bus, id))
            .is_ok_and(|items| !items.is_empty())
    }

    fn set(&self, id: &SecretId, value: &str) -> Result<(), String> {
        let bus = bus()?;
        let session = ObjectPath::try_from(session(&bus)?).map_err(|e| e.to_string())?;
        let alias = call(
            &bus,
            ROOT,
            "org.freedesktop.Secret.Service",
            "ReadAlias",
            Some(&("default",).to_variant()),
        )?;
        let (collection,): (ObjectPath,) = alias.get().ok_or("unreadable alias")?;
        if collection.as_str() == "/" {
            return Err("no default keyring".into());
        }
        let label = format!("Myna: {} {}", id.task, id.key);
        let properties: HashMap<String, glib::Variant> = HashMap::from([
            (
                "org.freedesktop.Secret.Item.Label".to_owned(),
                label.to_variant(),
            ),
            (
                "org.freedesktop.Secret.Item.Attributes".to_owned(),
                attributes(id).to_variant(),
            ),
        ]);
        let secret = (
            session,
            Vec::<u8>::new(),
            value.as_bytes().to_vec(),
            "text/plain",
        );
        let args = (properties, secret, true).to_variant();
        let reply = call(
            &bus,
            collection.as_str(),
            "org.freedesktop.Secret.Collection",
            "CreateItem",
            Some(&args),
        )?;
        let (item, prompt): (ObjectPath, ObjectPath) = reply.get().ok_or("unreadable answer")?;
        if item.as_str() == "/" && prompt.as_str() != "/" {
            return Err("the keyring is locked".into());
        }
        Ok(())
    }

    fn clear(&self, id: &SecretId) -> Result<(), String> {
        let bus = bus()?;
        for item in find(&bus, id)? {
            call(&bus, &item, "org.freedesktop.Secret.Item", "Delete", None)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A keyring in memory: what the page's tests write to.
    #[derive(Default)]
    pub(crate) struct Memory(pub RefCell<Vec<(SecretId, String)>>);

    impl SecretStore for Memory {
        fn is_set(&self, id: &SecretId) -> bool {
            self.0.borrow().iter().any(|(i, _)| i == id)
        }
        fn set(&self, id: &SecretId, value: &str) -> Result<(), String> {
            self.0.borrow_mut().retain(|(i, _)| i != id);
            self.0.borrow_mut().push((id.clone(), value.to_owned()));
            Ok(())
        }
        fn clear(&self, id: &SecretId) -> Result<(), String> {
            self.0.borrow_mut().retain(|(i, _)| i != id);
            Ok(())
        }
    }

    #[test]
    fn an_item_is_found_by_what_it_is_for_never_by_its_value() {
        let id = SecretId {
            setup: "s".into(),
            task: "text.ask".into(),
            key: "key".into(),
        };
        let found = attributes(&id);
        assert_eq!(found["xdg:schema"], SCHEMA);
        assert_eq!(
            (
                found["setup"].as_str(),
                found["task"].as_str(),
                found["key"].as_str()
            ),
            ("s", "text.ask", "key")
        );
        assert_eq!(found.len(), 4);
    }
}
