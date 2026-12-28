//! The publisher the HUD consumes, reduced to what it reads.

#![expect(clippy::expect_used, reason = "integration test helpers")]

use myna_hud::dbus_consumer::{BUS_NAME, OBJECT_PATH};

struct Dictation {
    state: String,
    message: String,
    draft_text: String,
    draft_tail: String,
}

#[zbus::interface(name = "com.canonical.Myna.Dictation")]
impl Dictation {
    #[zbus(property)]
    fn state(&self) -> String {
        self.state.clone()
    }
    #[zbus(property)]
    fn status_message(&self) -> String {
        self.message.clone()
    }
    #[expect(clippy::unused_self, reason = "zbus interface property requires &self")]
    #[zbus(property)]
    fn audio_rms(&self) -> f64 {
        0.0
    }
    #[expect(clippy::unused_self, reason = "zbus interface property requires &self")]
    #[zbus(property)]
    fn audio_peak(&self) -> f64 {
        0.0
    }
    #[zbus(property)]
    fn draft_text(&self) -> String {
        self.draft_text.clone()
    }
    #[zbus(property)]
    fn draft_tail(&self) -> String {
        self.draft_tail.clone()
    }
    #[expect(clippy::unused_self, reason = "zbus interface property requires &self")]
    #[zbus(property)]
    fn hud_style(&self) -> String {
        "bar".into()
    }
    #[expect(clippy::unused_self, reason = "zbus interface method requires &self")]
    fn register_client(&self) -> u32 {
        1
    }
}

/// `com.canonical.Myna.Dictation` on the bus at `address`, in `state`.
pub(crate) fn serve(address: &str, state: &str) -> zbus::Connection {
    zbus::block_on(
        zbus::connection::Builder::address(address)
            .name(BUS_NAME)
            .serve_at(
                OBJECT_PATH,
                Dictation {
                    state: state.into(),
                    message: String::new(),
                    draft_text: String::new(),
                    draft_tail: String::new(),
                },
            )
            .build(),
    )
    .expect("publish com.canonical.Myna.Dictation")
}

/// Publish a new state and status message.
pub(crate) fn publish(connection: &zbus::Connection, state: &str, message: &str) {
    zbus::block_on(async {
        let iface = connection
            .object_server()
            .interface::<_, Dictation>(OBJECT_PATH)
            .await
            .expect("served interface");
        {
            let mut dictation = iface.get_mut().await;
            dictation.state = state.into();
            dictation.message = message.into();
        }
        let emitter = iface.signal_emitter();
        let dictation = iface.get().await;
        dictation
            .status_message_changed(emitter)
            .await
            .expect("emit StatusMessage");
        dictation.state_changed(emitter).await.expect("emit State");
    });
}

/// Publish the text a processing graph holds back, and the guess after it.
pub(crate) fn hold(connection: &zbus::Connection, text: &str, tail: &str) {
    zbus::block_on(async {
        let iface = connection
            .object_server()
            .interface::<_, Dictation>(OBJECT_PATH)
            .await
            .expect("served interface");
        {
            let mut dictation = iface.get_mut().await;
            dictation.draft_text = text.into();
            dictation.draft_tail = tail.into();
        }
        let emitter = iface.signal_emitter();
        let dictation = iface.get().await;
        dictation
            .draft_tail_changed(emitter)
            .await
            .expect("emit DraftTail");
        dictation
            .draft_text_changed(emitter)
            .await
            .expect("emit DraftText");
    });
}
