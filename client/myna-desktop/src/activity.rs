//! The activity tracker is `myna_providers::activity`; this publishes what it
//! reports on the daemon's bus.

use std::sync::Arc;

use tokio::sync::mpsc;

pub use myna_providers::activity::*;

/// Publish what `tracker` reports on `bus`, and give it the time once a
/// second.
pub fn publish(
    tracker: Arc<Tracker>,
    mut rx: mpsc::UnboundedReceiver<Out>,
    bus: crate::dbus::SharedBus,
) {
    use crate::dbus::PropertyValue;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                out = rx.recv() => {
                    let Some(out) = out else { return };
                    let (name, json) = match out {
                        Out::Activity(json) => ("Activity", json),
                        Out::Announcement(json) => ("Announcement", json),
                    };
                    bus.lock().await.set_property(name, PropertyValue::Str(json)).await;
                }
                _ = tick.tick() => tracker.tick(),
            }
        }
    });
}
