//! The speech suite: the backend-neutral invariants of [`crate::speech`].

#![expect(clippy::unwrap_used, reason = "conformance test suite")]

use super::Report;
use crate::speech::Speaker;

/// What the service was asked to say: the text and the language.
pub type Said = (String, Option<String>);

/// Sets up one case over a service that accepts text.
pub trait Fixture {
    /// A fresh backend over a speech service that works.
    fn setup(&mut self) -> Box<dyn Speaker>;

    /// What the service has been given since `setup`, in order, as it
    /// received it.
    fn said(&mut self) -> Vec<Said>;
}

/// Run every check against `fixture`'s backend. Panics on a violation.
pub async fn run(fixture: &mut dyn Fixture) -> Report {
    let mut report = Report::default();

    let speaker = fixture.setup();
    speaker
        .speak("Hello there.", Some("en"), None)
        .await
        .unwrap();
    speaker.speak("Hola.", None, None).await.unwrap();
    assert_eq!(
        fixture.said(),
        [
            ("Hello there.".to_owned(), Some("en".to_owned())),
            ("Hola.".to_owned(), None),
        ],
        "text_and_language_arrive"
    );
    report.passed.push("text_and_language_arrive");

    let speaker = fixture.setup();
    speaker.speak(" \n\t ", Some("en"), None).await.unwrap();
    assert!(fixture.said().is_empty(), "blank_text_queues_nothing");
    report.passed.push("blank_text_queues_nothing");

    let speaker = fixture.setup();
    let awkward = "One.\n.\n.dot first\n..two\n\nLast.";
    speaker.speak(awkward, None, None).await.unwrap();
    assert_eq!(
        fixture.said(),
        [(awkward.to_owned(), None)],
        "awkward_text_arrives_intact"
    );
    report.passed.push("awkward_text_arrives_intact");
    report
}
