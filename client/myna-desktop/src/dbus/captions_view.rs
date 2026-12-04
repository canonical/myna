//! The caption overlay's two switches, carried to the shell that draws it as
//! `CaptionsShown` and `CaptionsAnnounce`.
//!
//! Settings writes them to the store, the one source of truth the daemon
//! alone reads, so the extension (which cannot read the confined store) is
//! told over the channel it already follows, as `HudStyle` is.

use tokio::sync::watch;

use crate::dbus::{PropertyValue, SharedBus};

/// Whether the captions are drawn.
pub const SHOWN: &str = "CaptionsShown";
/// Whether finished sentences are read out to a screen reader.
pub const ANNOUNCE: &str = "CaptionsAnnounce";

/// Publish both switches, then each change, until a sender is dropped.
pub async fn run(
    bus: SharedBus,
    mut shown: watch::Receiver<bool>,
    mut announce: watch::Receiver<bool>,
) {
    loop {
        let (s, a) = (*shown.borrow_and_update(), *announce.borrow_and_update());
        {
            let mut bus = bus.lock().await;
            bus.set_property(SHOWN, PropertyValue::Bool(s)).await;
            bus.set_property(ANNOUNCE, PropertyValue::Bool(a)).await;
        }
        let changed = tokio::select! {
            changed = shown.changed() => changed,
            changed = announce.changed() => changed,
        };
        if changed.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::{DictationService, FakeBus};

    #[tokio::test]
    async fn both_switches_are_published_at_once_and_on_each_change() {
        let fake = FakeBus::new();
        let service = DictationService::new(fake.clone());
        let (shown, shown_rx) = watch::channel(false);
        let (announce, announce_rx) = watch::channel(true);

        let handle = tokio::spawn(run(service.bus(), shown_rx, announce_rx));
        tokio::task::yield_now().await;
        assert_eq!(fake.property(SHOWN), Some(PropertyValue::Bool(false)));
        assert_eq!(fake.property(ANNOUNCE), Some(PropertyValue::Bool(true)));

        shown.send(true).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(fake.property(SHOWN), Some(PropertyValue::Bool(true)));
        announce.send(false).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(fake.property(ANNOUNCE), Some(PropertyValue::Bool(false)));

        drop((shown, announce));
        handle.await.unwrap();
    }
}
