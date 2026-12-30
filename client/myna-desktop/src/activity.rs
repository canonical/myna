//! The activity tracker is `myna_providers::activity`; this publishes what it
//! reports on the daemon's bus.

use std::sync::Arc;

use tokio::sync::mpsc;

pub use myna_providers::activity::*;

/// Publish what `tracker` reports on `bus`, and give it the time once a
/// second while a phase that time changes is under way: an idle daemon sets
/// no timer.
pub fn publish(
    tracker: Arc<Tracker>,
    mut rx: mpsc::UnboundedReceiver<Out>,
    bus: crate::dbus::SharedBus,
) {
    use crate::dbus::PropertyValue;
    tokio::spawn(async move {
        let mut tick = None;
        loop {
            if tracker.timed() {
                tick.get_or_insert_with(|| myna_clock::interval(std::time::Duration::from_secs(1)));
            } else {
                tick = None;
            }
            tokio::select! {
                out = rx.recv() => {
                    let Some(out) = out else { return };
                    let (name, json) = match out {
                        Out::Activity(json) => ("Activity", json),
                        Out::Announcement(json) => ("Announcement", json),
                    };
                    bus.lock().await.set_property(name, PropertyValue::Str(json)).await;
                }
                () = tracker.phase_set() => {}
                () = async {
                    match tick.as_mut() {
                        Some(tick) => tick.tick().await,
                        None => std::future::pending().await,
                    }
                } => tracker.tick(),
            }
        }
    });
}
