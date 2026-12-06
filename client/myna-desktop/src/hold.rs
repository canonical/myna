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
pub fn settled(pending: &str) -> usize {
    let ends = sentence_ends(pending);
    ends.len()
        .checked_sub(2)
        .and_then(|i| ends.get(i).copied())
        .unwrap_or(0)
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
/// space join verbatim (contract I2); others get one, never a double space.
pub fn append(pending: &mut String, text: &str) {
    if !pending.is_empty()
        && !pending.ends_with(char::is_whitespace)
        && !text.starts_with(char::is_whitespace)
    {
        pending.push(' ');
    }
    pending.push_str(text);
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
}
