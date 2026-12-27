//! Escape for the pill, held by the host where the HUD cannot hold it: on
//! Plasma's Wayland session the key is kglobalacceld's to give, and the
//! snap's confinement keeps the HUD from asking. The host is unconfined, so
//! it reads the daemon's `Activity`, holds Escape while a step wants it, and
//! answers a press with the daemon's `Escape()`. The pill says "Esc to skip"
//! only when the host tells it so at start.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gio::glib;
use gio::prelude::*;
use myna_core::activity::Activity;
use myna_platform::session_keys::SessionKeys;
use myna_platform::{Profile, Session};
use myna_platform_linux::session_keys::{Escape, KdeSessionKeys};

use super::{DAEMON_BUS_NAME, DAEMON_OBJECT_PATH};

pub(super) const INTERFACE: &str = "com.canonical.Myna.Dictation";

/// The hold on Escape, if this session has one to give.
pub struct Hold {
    escape: Escape,
    watching: RefCell<Option<gio::SignalSubscription>>,
}

impl std::fmt::Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hold").finish_non_exhaustive()
    }
}

impl Hold {
    /// The hold for `session`, or none where the HUD or the shell does it.
    pub fn for_session(session: &Session) -> Option<Rc<Self>> {
        if Profile::for_session(session) != Profile::Kde {
            return None;
        }
        KdeSessionKeys::give_back_a_dead_holders_key();
        if !KdeSessionKeys.capabilities().grab {
            return None;
        }
        Some(Rc::new(Self {
            escape: Escape::new(Box::new(KdeSessionKeys), Arc::new(report_press)),
            watching: RefCell::new(None),
        }))
    }

    /// The daemon appeared on `conn`: follow its activity from now on.
    pub fn follow(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let hold = Rc::downgrade(self);
        let subscription = conn.subscribe_to_signal(
            Some(DAEMON_BUS_NAME),
            Some("org.freedesktop.DBus.Properties"),
            Some("PropertiesChanged"),
            Some(DAEMON_OBJECT_PATH),
            Some(INTERFACE),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(hold) = hold.upgrade() else { return };
                let Some((_, changed, _)) =
                    signal
                        .parameters
                        .get::<(String, glib::VariantDict, Vec<String>)>()
                else {
                    return;
                };
                if let Some(json) = changed.lookup::<String>("Activity").ok().flatten() {
                    hold.apply(&json);
                }
            },
        );
        *self.watching.borrow_mut() = Some(subscription);
        let hold = Rc::downgrade(self);
        conn.call(
            Some(DAEMON_BUS_NAME),
            DAEMON_OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&(INTERFACE, "Activity").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
            move |reply| {
                let json = reply
                    .ok()
                    .and_then(|r| r.get::<(glib::Variant,)>())
                    .and_then(|(v,)| v.get::<String>());
                if let (Some(hold), Some(json)) = (hold.upgrade(), json) {
                    hold.apply(&json);
                }
            },
        );
    }

    /// The daemon is gone: nothing wants Escape.
    pub fn forget(&self) {
        self.watching.borrow_mut().take();
        self.escape.follow(None);
    }

    /// The host ends: give the key back before the process does.
    pub fn release(&self) {
        self.forget();
        self.escape.release();
    }

    fn apply(&self, json: &str) {
        let activity = serde_json::from_str::<Activity>(json).ok();
        self.escape.follow(activity.as_ref());
    }
}

/// One physical press, to the daemon. Fire and forget: the daemon tells a
/// double from a single by when it hears each.
fn report_press() {
    let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    conn.call(
        Some(DAEMON_BUS_NAME),
        DAEMON_OBJECT_PATH,
        INTERFACE,
        "Escape",
        None,
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
        |reply| {
            if let Err(e) = reply {
                myna_core::info_log!("hud-host", "Escape not reported: {e}");
            }
        },
    );
}
