//! The two ways a press reaches the daemon: the desktop's `GlobalShortcuts`
//! portal, and the control socket it falls back to.

use std::time::Duration;

use myna_desktop::autostart::Autostart;
use myna_desktop::dbus::{PropertyValue, SharedBus};
use myna_desktop::shortcut::control::{ControlTrigger, listen};
use myna_desktop::shortcut::portal::Binding;

use super::{Args, control_path};

/// How long shutdown waits for the portal task to close a pending request
/// and its session. Each Close is bounded by portal.rs's 2 s `CLOSE_TIMEOUT`,
/// so 6 s covers both in sequence plus publishing the control fallback.
const PORTAL_STOP_TIMEOUT: Duration = Duration::from_secs(6);

/// Publish how the key reaches the daemon. Old Myna Settings releases read
/// this to decide whether they must install a desktop shortcut themselves.
pub(super) async fn publish_activation(bus: Option<&SharedBus>, value: &str) {
    if let Some(bus) = bus {
        bus.lock()
            .await
            .set_property("Activation", PropertyValue::Str(value.to_owned()))
            .await;
    }
}

/// Publish the shortcut's state as the `Setup` property, for Myna Settings,
/// as it changes. It says nothing about the model: Settings asks the provider
/// itself, and a timer here would contact an idle one (see `publish_engines`).
async fn publish_setup(bus: SharedBus, binding: Binding, autostart: Autostart) {
    let mut status = binding.watch_status();
    let mut trigger = binding.watch_trigger();
    let mut login = autostart.watch_unavailable();
    loop {
        let shortcut = status.borrow_and_update().as_str();
        let key = trigger.borrow_and_update().clone();
        let json = setup_value(shortcut, key.as_deref(), *login.borrow_and_update()).to_string();
        bus.lock()
            .await
            .set_property("Setup", PropertyValue::Str(json))
            .await;
        tokio::select! {
            changed = status.changed() => if changed.is_err() { return },
            changed = trigger.changed() => if changed.is_err() { return },
            changed = login.changed() => if changed.is_err() { return },
        }
    }
}

/// The `Setup` value: the shortcut's state, and `autostart` only when the
/// desktop turned out unable to start the app at login.
fn setup_value(
    shortcut: &str,
    trigger: Option<&str>,
    autostart_unavailable: bool,
) -> serde_json::Value {
    if autostart_unavailable {
        serde_json::json!({ "shortcut": shortcut, "trigger": trigger, "autostart": "unavailable" })
    } else {
        serde_json::json!({ "shortcut": shortcut, "trigger": trigger })
    }
}

/// The portal task and the handle that stops it (and closes a pending dialog).
pub(super) struct PortalTask {
    pub(super) binding: Binding,
    pub(super) handle: tokio::task::JoinHandle<()>,
}

impl PortalTask {
    pub(super) async fn stop(self) {
        self.binding.shutdown();
        match myna_clock::timeout(PORTAL_STOP_TIMEOUT, self.handle).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => myna_core::dbg_log!("trigger", "portal task ended badly: {error}"),
            Err(_) => {
                myna_core::dbg_log!("trigger", "portal task did not close its request in time");
            }
        }
    }
}

/// The portal path's two sources: the control socket stays bound as the
/// fallback, and the portal task binds the shortcut when Myna Settings asks
/// through `RequestShortcut`. Startup is quiet unless a confirmed shortcut
/// can be restored; dictation never opens the shortcut dialog.
pub(super) async fn portal_activation(
    args: &Args,
    pump_bus: Option<&SharedBus>,
    trigger: &ControlTrigger,
    binding: Binding,
    autostart: Autostart,
) -> PortalTask {
    control_activation(args, pump_bus, trigger).await;
    if let Some(bus) = pump_bus {
        tokio::spawn(publish_setup(
            SharedBus::clone(bus),
            binding.clone(),
            autostart,
        ));
    }
    let handle = tokio::spawn(myna_desktop::shortcut::portal::serve(
        trigger.poke(),
        pump_bus.cloned(),
        binding.clone(),
    ));
    PortalTask { binding, handle }
}

/// The fallback path: only the control socket, poked by a desktop shortcut.
pub(super) async fn control_activation(
    args: &Args,
    pump_bus: Option<&SharedBus>,
    trigger: &ControlTrigger,
) {
    publish_activation(pump_bus, "control").await;
    tokio::spawn(listen(control_path(args), trigger.poke()));
}

/// Resolve on SIGTERM (systemd stop/restart) or SIGINT (a foreground daemon).
pub(super) async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(signal) => signal,
        Err(error) => {
            myna_core::dbg_log!("desktop", "cannot watch SIGTERM: {error}");
            return futures_util::future::pending().await;
        }
    };
    let mut interrupt = match signal(SignalKind::interrupt()) {
        Ok(signal) => signal,
        Err(error) => {
            myna_core::dbg_log!("desktop", "cannot watch SIGINT: {error}");
            return futures_util::future::pending().await;
        }
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::setup_value;

    #[test]
    fn setup_names_autostart_only_when_the_desktop_cannot() {
        let json = setup_value("bound", Some("Super+T"), false);
        assert_eq!(json.get("shortcut"), Some(&"bound".into()));
        assert!(json.get("autostart").is_none());
        let json = setup_value("unbound", None, true);
        assert_eq!(json.get("autostart"), Some(&"unavailable".into()));
    }
}
