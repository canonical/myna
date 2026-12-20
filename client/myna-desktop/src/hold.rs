//! The held-text view on the daemon's bus; the holding itself is
//! `myna_providers::hold`.

use async_trait::async_trait;

use crate::dbus::{PropertyValue, SharedBus};

pub use myna_providers::hold::{DraftView, NoDraftView, append, continues_after, settled};

/// Publishes held text as the `DraftText` and `DraftTail` bus properties,
/// for whichever desktop component draws it.
pub struct BusDraftView {
    bus: SharedBus,
    shown: (String, String),
}

impl std::fmt::Debug for BusDraftView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BusDraftView").finish_non_exhaustive()
    }
}

impl BusDraftView {
    pub fn new(bus: SharedBus) -> Self {
        Self {
            bus,
            shown: Default::default(),
        }
    }
}

#[async_trait]
impl DraftView for BusDraftView {
    async fn show(&mut self, stable: &str, tail: &str) {
        let mut bus = self.bus.lock().await;
        // The tail first: a reader that redraws on `DraftText` then sees
        // the pair that belongs together.
        if self.shown.1 != tail {
            tail.clone_into(&mut self.shown.1);
            bus.set_property("DraftTail", PropertyValue::Str(tail.into()))
                .await;
        }
        if self.shown.0 != stable {
            stable.clone_into(&mut self.shown.0);
            bus.set_property("DraftText", PropertyValue::Str(stable.into()))
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bus_view_is_named() {
        let draft_view = BusDraftView::new(
            crate::dbus::DictationService::new(crate::dbus::FakeBus::new()).bus(),
        );
        assert!(format!("{draft_view:?}").contains("BusDraftView"));
    }
}
