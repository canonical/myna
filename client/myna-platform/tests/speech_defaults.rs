//! A speech service that implements only `speak` still answers the rest of
//! the contract: it reads at its own pace and never has a backlog.

#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::sync::Mutex;

use async_trait::async_trait;
use myna_platform::speech::{SpeakError, Speaker};

type Heard = Vec<(String, Option<String>, Option<String>)>;

#[derive(Default)]
struct Plain {
    heard: Mutex<Heard>,
}

#[async_trait]
impl Speaker for Plain {
    async fn speak(
        &self,
        text: &str,
        language: Option<&str>,
        voice: Option<&str>,
    ) -> Result<(), SpeakError> {
        self.heard.lock().unwrap().push((
            text.to_owned(),
            language.map(str::to_owned),
            voice.map(str::to_owned),
        ));
        Ok(())
    }
}

#[tokio::test]
async fn a_service_that_cannot_hurry_reads_at_its_own_pace() {
    let plain = Plain::default();
    plain
        .speak_at("hello", Some("en"), Some("amy"), 1.8)
        .await
        .unwrap();
    assert_eq!(
        *plain.heard.lock().unwrap(),
        [("hello".into(), Some("en".into()), Some("amy".into()))]
    );
}

#[test]
fn a_service_with_no_queue_never_has_a_backlog() {
    assert_eq!(Plain::default().backlog(), 0);
}
