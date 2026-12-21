//! What a past dictation shows of its changes, GTK-free: a text marked up
//! against the text it came from, and the same said in words, since strike
//! and underline do not reach a screen reader.

use myna_core::word_diff::{self, Change, Op};

/// A text with its changes against the text it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Block {
    /// Pango markup: removed text struck through and dimmed, added text
    /// underlined, the rest as it was.
    pub markup: String,
    /// The changes in words, empty when there are none.
    pub said: String,
    pub changed: bool,
}

/// `to`, marked up against `from`.
pub(super) fn block(from: &str, to: &str) -> Block {
    use std::fmt::Write as _;
    let pieces = word_diff::diff(from, to);
    let changes = word_diff::changes(&pieces);
    let mut markup = String::new();
    let mut before = Op::Same;
    for piece in &pieces {
        let body = piece.text.trim_start();
        let lead = piece
            .text
            .get(..piece.text.len() - body.len())
            .unwrap_or_default();
        // Removed text directly followed by its replacement would read as
        // one misspelt word.
        let joined = before == Op::Removed && piece.op == Op::Added && lead.is_empty();
        before = piece.op;
        markup.push_str(&myna_control::markup::escape_markup(lead));
        if joined {
            markup.push(' ');
        }
        let body = myna_control::markup::escape_markup(body);
        match piece.op {
            Op::Same => markup.push_str(&body),
            Op::Removed => {
                let _written = write!(markup, "<s><span alpha=\"55%\">{body}</span></s>");
            }
            Op::Added => {
                let _written = write!(markup, "<u>{body}</u>");
            }
        }
    }
    Block {
        markup,
        said: say(&changes),
        changed: !changes.is_empty(),
    }
}

fn say(changes: &[Change]) -> String {
    changes
        .iter()
        .map(|change| {
            let (removed, added) = (&change.removed, &change.added);
            let line = match (removed.is_empty(), added.is_empty()) {
                (false, true) => gettextrs::gettext("Removed: {removed}"),
                (true, false) => gettextrs::gettext("Added: {added}"),
                _ => gettextrs::gettext("Replaced: {removed} with: {added}"),
            };
            line.replace("{removed}", removed).replace("{added}", added)
        })
        .collect::<Vec<_>>()
        .join(". ")
}

/// The distinct spoken command phrases that fired, in the order they first
/// appeared, formatted for display and screen readers; empty when none fired.
pub(super) fn commands(fired: &[String]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for phrase in fired {
        let phrase = phrase.trim();
        if !phrase.is_empty() && !seen.contains(&phrase) {
            seen.push(phrase);
        }
    }
    if seen.is_empty() {
        return String::new();
    }
    let list = seen.join(", ");
    // TRANSLATORS: {commands} is one or more spoken command phrases that fired in a step.
    gettextrs::ngettext(
        "Command: {commands}",
        "Commands: {commands}",
        u32::try_from(seen.len()).unwrap_or(u32::MAX),
    )
    .replace("{commands}", &list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_phrase_is_struck_and_said_not_only_coloured() {
        let b = block("so bad. sorry, scratch that. so good", "so bad. so good");
        assert!(b.changed);
        assert!(
            b.markup
                .contains(" <s><span alpha=\"55%\">sorry, scratch that.</span></s>"),
            "{}",
            b.markup
        );
        assert_eq!(b.said, "Removed: sorry, scratch that.");
    }

    #[test]
    fn an_added_word_is_underlined_and_said() {
        let b = block("hello world", "hello, world");
        assert!(b.markup.contains("<u>,</u>"), "{}", b.markup);
        assert_eq!(b.said, "Added: ,");
    }

    #[test]
    fn a_replacement_is_not_run_into_the_word_it_replaces() {
        let b = block("one", "One.");
        assert!(b.markup.contains("</s> <u>One.</u>"), "{}", b.markup);
        assert_eq!(b.said, "Replaced: one with: One.");
    }

    #[test]
    fn a_replacement_is_said_as_one_change() {
        let b = block("twenty five", "25");
        assert_eq!(b.said, "Replaced: twenty five with: 25");
    }

    #[test]
    fn unchanged_text_is_plain_and_says_nothing() {
        let b = block("a < b & c", "a < b & c");
        assert!(!b.changed);
        assert_eq!(b.markup, "a &lt; b &amp; c");
        assert_eq!(b.said, "");
    }

    #[test]
    fn text_is_escaped_inside_the_marks() {
        let b = block("a <b>", "a");
        assert!(b.markup.contains("&lt;"), "{}", b.markup);
        assert!(!b.markup.contains("<b>"));
    }

    #[test]
    fn fired_commands_format_distinct_phrases_in_order_and_are_empty_when_none() {
        assert_eq!(commands(&[]), "");
        assert_eq!(commands(&["  ".into()]), "");
        assert_eq!(
            commands(&["new paragraph".into()]),
            "Command: new paragraph"
        );
        assert_eq!(
            commands(&["new line".into(), "new line".into()]),
            "Command: new line"
        );
        assert_eq!(
            commands(&[
                "open quote".into(),
                "new line".into(),
                "close quote".into(),
                "new line".into(),
            ]),
            "Commands: open quote, new line, close quote"
        );
    }
}
