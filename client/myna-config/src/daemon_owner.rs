//! Who owns the daemon's bus name, as the bus says it.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;
#[cfg(test)]
use gtk::glib::prelude::ToVariant;
use gtk4 as gtk;

pub(crate) const DICTATION_BUS: &str = "com.canonical.Myna.Dictation";
#[cfg(test)]
const DICTATION_PATH: &str = "/com/canonical/Myna/Dictation";

pub(crate) struct DaemonOwner {
    owner: Rc<RefCell<Option<String>>>,
    unwatch: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl DaemonOwner {
    /// Follow the name on `connection`, or on the session bus; `changed`
    /// runs after every change of owner. The bus' word, not a proxy's: a
    /// proxy reports no owner until the owner has answered its first read.
    pub(crate) fn watch(connection: Option<gio::DBusConnection>, changed: Box<dyn Fn()>) -> Self {
        let owner = Rc::new(RefCell::new(None));
        let changed: Rc<dyn Fn()> = Rc::from(changed);
        let appeared = {
            let owner = Rc::clone(&owner);
            let changed = Rc::clone(&changed);
            move |_: gio::DBusConnection, _: &str, who: &str| {
                owner.replace(Some(who.to_owned()));
                changed();
            }
        };
        let vanished = {
            let owner = Rc::clone(&owner);
            move |_: gio::DBusConnection, _: &str| {
                owner.replace(None);
                changed();
            }
        };
        let flags = gio::BusNameWatcherFlags::NONE;
        let unwatch: Box<dyn FnOnce()> = match connection {
            Some(connection) => {
                let id = gio::bus_watch_name_on_connection(
                    &connection,
                    DICTATION_BUS,
                    flags,
                    appeared,
                    vanished,
                );
                Box::new(move || gio::bus_unwatch_name(id))
            }
            None => {
                let id = gio::bus_watch_name(
                    gio::BusType::Session,
                    DICTATION_BUS,
                    flags,
                    appeared,
                    vanished,
                );
                Box::new(move || gio::bus_unwatch_name(id))
            }
        };
        Self {
            owner,
            unwatch: RefCell::new(Some(unwatch)),
        }
    }

    /// The unique name owning the daemon's name, if any.
    pub(crate) fn owner(&self) -> Option<String> {
        self.owner.borrow().clone()
    }
}

impl Drop for DaemonOwner {
    fn drop(&mut self) {
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_freedesktop::testing;
    use std::time::{Duration, Instant};

    fn daemon_answering_slowly(address: &str, ready: std::sync::mpsc::Sender<()>) {
        testing::serve_as(address, DICTATION_BUS, ready, |connection| {
            let node = gio::DBusNodeInfo::for_xml(
                "<node><interface name='com.canonical.Myna.Dictation'>\
                   <property name='State' type='s' access='read'/>\
                 </interface></node>",
            )
            .unwrap();
            let interface = node.lookup_interface(DICTATION_BUS).unwrap();
            connection
                .register_object(DICTATION_PATH, &interface)
                .property(|_, _, _, _, _| {
                    std::thread::sleep(Duration::from_secs(3));
                    "idle".to_variant()
                })
                .build()
                .unwrap();
        });
    }

    #[test]
    fn a_daemon_owning_its_name_is_running_though_it_answers_slowly() {
        testing::on_own_context(a_slow_daemon_owning_its_name);
    }

    fn a_slow_daemon_owning_its_name() {
        let (bus, address) = testing::bus();
        let connection = testing::connect_to(&address);
        let watch = DaemonOwner::watch(Some(connection), Box::new(|| {}));
        testing::settle();
        let (ready, owned) = std::sync::mpsc::channel();
        let thread = std::thread::spawn({
            let address = address.clone();
            move || daemon_answering_slowly(&address, ready)
        });
        owned.recv().unwrap();

        let started = Instant::now();
        while watch.owner().is_none() && started.elapsed() < Duration::from_millis(1500) {
            testing::settle();
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(
            watch.owner().is_some(),
            "not running after {:?}",
            started.elapsed()
        );
        drop(bus);
        drop(thread.join());
    }
}
