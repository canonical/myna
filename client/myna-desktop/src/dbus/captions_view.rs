//! The caption overlay's look, carried to the shell that draws it as
//! `CaptionsLook`.
//!
//! Settings writes it to the store, the one source of truth the daemon
//! alone reads, so the extension (which cannot read the confined store) is
//! told over the channel it already follows, as `HudStyle` is.

use myna_settings::captions_look::Look;
use tokio::sync::watch;

use crate::dbus::{PropertyValue, SharedBus};

/// The font, opacity and tint of the captions, as JSON.
pub const LOOK: &str = "CaptionsLook";

/// Publish the look, then each change, until the sender is dropped.
pub async fn run(bus: SharedBus, mut look: watch::Receiver<Look>) {
    loop {
        let wire = look.borrow_and_update().to_wire();
        bus.lock()
            .await
            .set_property(LOOK, PropertyValue::Str(wire))
            .await;
        if look.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::{DictationService, FakeBus};

    #[tokio::test]
    async fn the_look_is_published_at_once_and_on_each_change() {
        let fake = FakeBus::new();
        let service = DictationService::new(fake.clone());
        let (look, look_rx) = watch::channel(Look::default());

        let handle = tokio::spawn(run(service.bus(), look_rx));
        tokio::task::yield_now().await;
        assert_eq!(fake.property(LOOK), Some(PropertyValue::Str("{}".into())));

        look.send(Look {
            opacity: Some(30),
            ..Look::default()
        })
        .unwrap();
        tokio::task::yield_now().await;
        let Some(PropertyValue::Str(wire)) = fake.property(LOOK) else {
            panic!("no look published");
        };
        assert_eq!(Look::from_wire(&wire).opacity, Some(30));

        drop(look);
        handle.await.unwrap();
    }
}
