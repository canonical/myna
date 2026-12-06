//! The clipboard suite: the backend-neutral invariants of
//! [`crate::clipboard`].

#![expect(clippy::unwrap_used, reason = "conformance test suite")]

use super::Report;
use crate::clipboard::Clipboard;

/// Sets up one case over a desktop that can hold text.
pub trait Fixture {
    /// A fresh backend over a desktop whose clipboard holds `before`.
    fn setup(&mut self, before: &str) -> Box<dyn Clipboard>;

    /// What the desktop's clipboard holds now, read the way another
    /// application would read it.
    fn contents(&mut self) -> String;
}

/// Run every check against `fixture`'s backend. Panics on a violation.
pub async fn run(fixture: &mut dyn Fixture) -> Report {
    let mut report = Report::default();

    let clipboard = fixture.setup("old");
    clipboard.set_text("Hello there.").await.unwrap();
    assert_eq!(fixture.contents(), "Hello there.", "text_replaces_contents");
    clipboard.set_text("Second.").await.unwrap();
    assert_eq!(fixture.contents(), "Second.", "text_replaces_contents");
    report.passed.push("text_replaces_contents");

    let clipboard = fixture.setup("keep me");
    clipboard.set_text(" \n\t ").await.unwrap();
    assert_eq!(fixture.contents(), "keep me", "blank_text_changes_nothing");
    report.passed.push("blank_text_changes_nothing");

    let clipboard = fixture.setup("");
    let awkward = "One.\n.\n.dot first\n\nTr\u{e8}s bien \u{1f600}\r\nLast.";
    clipboard.set_text(awkward).await.unwrap();
    assert_eq!(fixture.contents(), awkward, "awkward_text_arrives_intact");
    report.passed.push("awkward_text_arrives_intact");
    report
}
