//! The caption overlay's look, carried to the shell that draws it as
//! `CaptionsLook`.
//!
//! Settings writes it to the store, the one source of truth the daemon
//! alone reads, so the extension (which cannot read the confined store) is
//! told over the channel it already follows, as `HudStyle` is.

use gettextrs::gettext;
use myna_settings::captions_look::{Labels, Look};
use tokio::sync::watch;

use crate::dbus::{PropertyValue, SharedBus};

/// The font, opacity and tint of the captions, as JSON.
pub const LOOK: &str = "CaptionsLook";

/// What the controls of the caption window say, in the user's language.
fn labels() -> Labels {
    Labels {
        turn_off: gettext("Turn Off"),
        turn_off_tip: gettext("Turn these captions off, also in Myna Settings"),
        hide_tip: gettext("Hide until the next sound"),
        off_notice: gettext("Captions are off. Turn them on again in Myna Settings."),
    }
}

/// The look and the labels, as the property carries them.
fn wire_of(look: &Look, labels: &Labels) -> String {
    let mut wire = look.to_wire_map();
    wire.insert("labels".into(), labels.to_wire());
    serde_json::Value::Object(wire).to_string()
}

/// Publish the look, then each change, until the sender is dropped.
pub async fn run(bus: SharedBus, mut look: watch::Receiver<Look>) {
    loop {
        let wire = wire_of(&look.borrow_and_update(), &labels());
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
        let Some(PropertyValue::Str(first)) = fake.property(LOOK) else {
            panic!("no look published");
        };
        assert_eq!(Look::from_wire(&first), Look::default());
        assert_eq!(Labels::from_wire(&first), Labels::default());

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
