//! Text heard but not yet in the field.
//!
//! IBus can add text to a field and never take it back, so text a graph may
//! still change is held until it is settled: everything but the last
//! finished sentence and the one being said, so a long dictation reaches
//! the field as it goes and each piece is processed on its own.

use async_trait::async_trait;

use crate::dbus::{PropertyValue, SharedBus};

/// How many bytes at the front of `pending` are settled. Always a character
/// boundary.
///
/// A sentence that the next finished one takes back ("scratch that") is
/// not released: both go to the steps as one piece, so the cue can reach it.
/// Sentences of lead-ins alone ("Sorry.") go with the cue, and while they are
/// the last finished ones a cue may still follow, so they are held too.
pub fn settled(pending: &str) -> usize {
    let ends = sentence_ends(pending);
    let Some(last) = ends.len().checked_sub(1) else {
        return 0;
    };
    let start = |i: usize| {
        i.checked_sub(1)
            .and_then(|j| ends.get(j).copied())
            .unwrap_or(0)
    };
    let sentence = |i: usize| {
        let range = start(i)..ends.get(i).copied().unwrap_or(0);
        pending.get(range).unwrap_or("")
    };
    use myna_core::retraction::{lead_in_only, takes_back_previous};
    let mut keep = last;
    while keep > 0 && lead_in_only(sentence(keep)) {
        keep -= 1;
    }
    if takes_back_previous(sentence(keep)) {
        while keep > 0 && lead_in_only(sentence(keep - 1)) {
            keep -= 1;
        }
        keep = keep.saturating_sub(1);
    }
    keep.checked_sub(1)
        .map_or(0, |i| ends.get(i).copied().unwrap_or(0))
}

/// The byte offset after each sentence that something follows: its closing
/// mark then whitespace, or at once after a full-width mark, which Chinese
/// and Japanese leave unspaced. A mark at the very end closes nothing yet:
/// the next piece may continue it ("3." then "5 metres").
fn sentence_ends(text: &str) -> Vec<usize> {
    let full_width = |c| matches!(c, '。' | '？' | '！');
    let mut ends = Vec::new();
    let (mut closed, mut closed_full_width) = (false, false);
    for (at, c) in text.char_indices() {
        if (closed && c.is_whitespace()) || (closed_full_width && !full_width(c)) {
            ends.push(at);
        }
        closed = matches!(c, '.' | '?' | '!') || full_width(c);
        closed_full_width = full_width(c);
    }
    ends
}

/// Add committed text to `pending`. Segments that carry their own leading
/// space join verbatim (contract I2); others get one where [`continues_after`]
/// says words meet, never a double space and never before a full stop.
pub fn append(pending: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if pending
        .chars()
        .next_back()
        .is_some_and(|before| continues_after(before, text))
    {
        pending.push(' ');
    }
    pending.push_str(text);
}

/// Whether `text` dictated after `before` needs a space between them. Not
/// at the start of a line or after an opening bracket, not before closing
/// punctuation, and not next to scripts written without spaces.
pub fn continues_after(before: char, text: &str) -> bool {
    let Some(first) = text.chars().next() else {
        return false;
    };
    !before.is_whitespace()
        && !first.is_whitespace()
        && !matches!(
            before,
            '(' | '[' | '{' | '\u{201C}' | '\u{2018}' | '\u{AB}' | '\u{BF}' | '\u{A1}'
        )
        && !matches!(
            first,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '\u{2026}'
        )
        && !written_without_spaces(before)
        && !written_without_spaces(first)
}

/// Chinese, Japanese and Thai characters, and the CJK punctuation and
/// full-width forms that go with them.
fn written_without_spaces(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0E00..=0x0E7F
            | 0x3000..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
    )
}

/// Where the user reads held text while it is not in the field.
#[async_trait]
pub trait DraftView: Send {
    /// `stable` is held text only processing may still change, `tail` the
    /// recogniser's current guess after it. Both empty hides the view.
    async fn show(&mut self, stable: &str, tail: &str);
}

/// Held text is seen only once it is typed.
pub struct NoDraftView;

#[async_trait]
impl DraftView for NoDraftView {
    async fn show(&mut self, _stable: &str, _tail: &str) {}
}

/// Publishes held text as the `DraftText` and `DraftTail` bus properties,
/// for whichever desktop component draws it.
pub struct BusDraftView {
    bus: SharedBus,
    shown: (String, String),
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
            self.shown.1 = tail.to_owned();
            bus.set_property("DraftTail", PropertyValue::Str(tail.into()))
                .await;
        }
        if self.shown.0 != stable {
            self.shown.0 = stable.to_owned();
            bus.set_property("DraftText", PropertyValue::Str(stable.into()))
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_finished_sentence_and_the_open_one_are_held() {
        assert_eq!(settled("One. Two"), 0);
        assert_eq!(settled("One. Two. Thr"), "One.".len());
        assert_eq!(settled("One. Two. Three."), "One.".len());
        assert_eq!(settled("一。二。三"), "一。".len());
        assert_eq!(settled("It is 3. 5 metres. Then"), "It is 3.".len());
    }

    #[test]
    fn nothing_appended_leaves_no_space_behind() {
        let mut text = "One.".to_owned();
        append(&mut text, "");
        assert_eq!(text, "One.");
        append(&mut text, "Two.");
        assert_eq!(text, "One. Two.");
    }

    /// Pieces meet like words: a space between words, none before a mark a
    /// later piece closes the sentence with, none beside Chinese, and a
    /// piece that brings its own space keeps it.
    #[test]
    fn pieces_join_like_the_words_they_are() {
        let joined = |pieces: &[&str]| {
            let mut text = String::new();
            for piece in pieces {
                append(&mut text, piece);
            }
            text
        };
        assert_eq!(joined(&["out of class", "."]), "out of class.");
        assert_eq!(
            joined(&["each other", ", to empathize"]),
            "each other, to empathize"
        );
        assert_eq!(
            joined(&["each other", "to empathize"]),
            "each other to empathize"
        );
        assert_eq!(joined(&["each other", " to"]), "each other to");
        assert_eq!(joined(&["你好", "世界"]), "你好世界");
        assert_eq!(joined(&["said (", "quietly"]), "said (quietly");
    }

    fn released(pending: &str) -> &str {
        pending.get(..settled(pending)).unwrap_or_default()
    }

    const BAD: &str = "It shapes in plugins bad.";
    const CUE: &str = "Sorry scratch that.";

    #[test]
    fn a_sentence_the_next_one_takes_back_is_not_released() {
        let held = |tail: &str| format!("{BAD} {CUE}{tail}");
        assert_eq!(settled(&held(" It is good")), 0);
        assert_eq!(settled(&held("")), 0);
        let pending = held(" It is good. More");
        assert_eq!(released(&pending), format!("{BAD} {CUE}"));
    }

    const HEARD: &str = "It ships in plugins bad. Sorry. Scratch that. It's in plugins good.";

    #[test]
    fn a_lead_in_sentence_is_held_with_the_sentence_before_it() {
        assert_eq!(settled("It ships in plugins bad. Sorry."), 0);
        assert_eq!(settled("It ships in plugins bad. Sorry. Scratch"), 0);
        assert_eq!(settled("One. Two. Sorry. Oh, sorry. Thr"), "One.".len());
        let pending = format!("{HEARD} More");
        assert_eq!(
            released(&pending),
            "It ships in plugins bad. Sorry. Scratch that."
        );
        assert_eq!(
            settled("It ships in plugins bad. Sorry. Scratch that. It"),
            0
        );
    }

    #[test]
    fn a_sentence_after_lead_ins_that_is_no_cue_releases_normally() {
        let pending = "One. Two. Sorry. I meant Tuesday. More";
        assert_eq!(released(pending), "One. Two. Sorry.");
        let pending = "One. Scratch that. Sorry. Four. More";
        assert_eq!(released(pending), "One. Scratch that. Sorry.");
    }

    #[test]
    fn a_cue_takes_back_only_the_sentence_before_it() {
        let pending = format!("One. {BAD} {CUE} It is good");
        assert_eq!(released(&pending), "One.");
        let pending = format!("One. Two. {BAD} {CUE} It is good");
        assert_eq!(released(&pending), "One. Two.");
        let pending = format!("One. {BAD} {CUE} Three. More");
        assert_eq!(released(&pending), format!("One. {BAD} {CUE}"));
    }

    #[test]
    fn a_cue_inside_its_sentence_and_other_scripts_hold_as_before() {
        assert_eq!(settled("One. Red, scratch that. Three"), "One.".len());
        assert_eq!(
            settled("One. Two. Red, scratch that. Four"),
            "One. Two.".len()
        );
        assert_eq!(settled("一。二。三"), "一。".len());
    }
}
