//! Who said what, in a captions setup's files.
//!
//! A file is only ever added to, so a word waits here until it is known who
//! said it: the speaker turns follow the sound by about a second, while the
//! speech model commits its words in bursts, mostly long after that.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use myna_core::Segment;
use myna_core::diarization::{SpeakerTurn, resolved_speaker_name, speaker_for_span};
use tokio::time::Instant;

use crate::captions_file::Lines;

/// The longest a committed word waits for a turn that covers it.
const WAIT: Duration = Duration::from_secs(3);

/// How far past its place a word is looked for in the text, in bytes: a later
/// "the" is not this one.
const NEAR: usize = 32;

#[derive(Debug, Default)]
pub(super) struct Labels {
    lines: Lines,
    /// Committed text not yet written.
    held: String,
    /// Timed words whose text has not come yet.
    coming: Vec<Segment>,
    /// The timed words of `held`, and when each has waited long enough.
    words: VecDeque<(Segment, Instant)>,
    /// The last commit came with timed words.
    timed: bool,
    /// The last text was a commit, not taken from a draft.
    committed: bool,
    /// The session's speaker turns so far.
    turns: Vec<SpeakerTurn>,
    /// The session's speakers in the order they first spoke.
    heard: Vec<u32>,
    /// Who said the last word written.
    last: Option<u32>,
    /// How much of `held` words that were not found in it may take up.
    missed: usize,
}

impl Labels {
    /// A session opens: its times and its speakers start anew.
    pub(super) fn begin(&mut self) {
        *self = Self {
            lines: std::mem::take(&mut self.lines),
            ..Self::default()
        };
    }

    /// The timed words of the text that comes next.
    pub(super) fn words(&mut self, words: &[Segment]) {
        self.coming.extend_from_slice(words);
    }

    pub(super) fn turns(&mut self, turns: &[SpeakerTurn]) {
        self.turns = turns.to_vec();
    }

    /// Text to write; `committed` by the model, whose timed words came first,
    /// or a sentence taken from a draft, whose words come with its commit.
    pub(super) fn text(&mut self, text: &str, committed: bool) {
        self.held.push_str(text);
        self.committed = committed;
        if committed {
            let due = Instant::now() + WAIT;
            self.timed = !self.coming.is_empty();
            self.words.extend(self.coming.drain(..).map(|w| (w, due)));
        }
    }

    /// When the next word has waited long enough.
    pub(super) fn due(&self) -> Option<Instant> {
        self.words.front().map(|(_, due)| *due)
    }

    /// What can be written now.
    pub(super) fn ready(&mut self) -> String {
        let reach = self.turns.iter().map(|t| t.end).fold(0.0, f64::max);
        let now = Instant::now();
        let mut out = self.write(|word, due| word.end <= reach || due <= now);
        // What follows the last word is its punctuation, or sentences whose
        // words are still to come.
        let waits = !self.committed
            || (self.timed && self.missed == 0 && self.held.contains(char::is_alphanumeric));
        if self.words.is_empty() && !waits {
            out.push_str(&self.flush());
        }
        out
    }

    /// All there is to write: no more turns are coming.
    pub(super) fn rest(&mut self) -> String {
        let words = std::mem::take(&mut self.coming);
        self.words
            .extend(words.into_iter().map(|w| (w, Instant::now())));
        self.write(|_, _| true) + &self.flush()
    }

    fn flush(&mut self) -> String {
        self.missed = 0;
        self.lines.feed(&std::mem::take(&mut self.held))
    }

    /// The line break that ends the line in progress, if any.
    pub(super) fn end(&mut self) -> String {
        self.lines.end()
    }

    fn write(&mut self, known: impl Fn(&Segment, Instant) -> bool) -> String {
        let mut out = String::new();
        while self.words.front().is_some_and(|(w, due)| known(w, *due)) {
            let Some((word, _)) = self.words.pop_front() else {
                break;
            };
            let said = word.text.trim();
            if said.is_empty() {
                continue;
            }
            let near = NEAR + self.missed;
            let Some(at) = self.held.find(said).filter(|at| *at <= near) else {
                self.missed += said.len() + 1;
                continue;
            };
            self.missed = 0;
            let speaker = speaker_for_span(word.start, word.end, &self.turns, self.last);
            // What stands before the word follows the one before it.
            if self.last.is_none() {
                self.speaks(speaker, &mut out);
            }
            let rest = self.held.split_off(at + said.len());
            let text = std::mem::replace(&mut self.held, rest);
            let (before, text) = text.split_at(at);
            out.push_str(&self.lines.feed(before));
            self.speaks(speaker, &mut out);
            out.push_str(&self.lines.feed(text));
        }
        out
    }

    /// `speaker` has the next word: on a line of their own.
    fn speaks(&mut self, speaker: Option<u32>, out: &mut String) {
        let Some(speaker) = speaker.filter(|s| self.last != Some(*s)) else {
            return;
        };
        self.last = Some(speaker);
        let at = self.heard.iter().position(|s| *s == speaker);
        let at = at.unwrap_or_else(|| {
            self.heard.push(speaker);
            self.heard.len() - 1
        });
        let number = u32::try_from(at + 1).unwrap_or(u32::MAX);
        let name = resolved_speaker_name(number, &HashMap::new());
        out.push_str(&self.lines.speaker(&name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(start: f64, end: f64, text: &str) -> Segment {
        Segment {
            start,
            end,
            text: text.into(),
            score: None,
        }
    }

    fn turn(start: f64, end: f64, speaker: u32) -> SpeakerTurn {
        SpeakerTurn {
            start,
            end,
            speaker,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn every_line_names_who_said_it() {
        let mut labels = Labels::default();
        labels.turns(&[turn(0.0, 2.0, 3), turn(2.0, 3.0, 0), turn(3.0, 9.0, 3)]);
        labels.words(&[
            word(0.1, 0.5, "Hello"),
            word(0.5, 1.0, "there."),
            word(1.0, 1.5, "Ready?"),
            word(2.1, 2.5, "Yes"),
            word(3.1, 3.5, "Good."),
        ]);
        labels.text("Hello there. Ready? Yes, Good.", true);
        assert_eq!(
            labels.ready() + &labels.end(),
            "Speaker 1: Hello there.\nSpeaker 1: Ready?\nSpeaker 2: Yes,\nSpeaker 1: Good.\n"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_word_waits_for_its_turn_but_not_for_ever() {
        let mut labels = Labels::default();
        labels.turns(&[turn(0.0, 1.0, 0)]);
        labels.words(&[word(0.0, 0.9, "One"), word(1.2, 1.6, "two.")]);
        labels.text("One two.", true);
        assert_eq!(labels.ready(), "Speaker 1: One");
        assert_eq!(labels.ready(), "");
        labels.turns(&[turn(0.0, 1.0, 0), turn(1.1, 1.7, 1)]);
        assert_eq!(labels.ready(), "\nSpeaker 2: two.");

        labels.words(&[word(5.0, 5.5, "Three.")]);
        labels.text(" Three.", true);
        assert_eq!(labels.ready(), "");
        tokio::time::sleep_until(labels.due().unwrap()).await;
        assert_eq!(labels.ready(), "\nSpeaker 2: Three.");
        assert_eq!(labels.due(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn with_no_turns_the_words_are_written_unnamed() {
        let mut labels = Labels::default();
        labels.words(&[word(0.0, 1.0, "Alone.")]);
        labels.text("Alone.", true);
        assert_eq!(labels.ready(), "");
        assert_eq!(labels.rest() + &labels.end(), "Alone.\n");
        labels.text("No times.", true);
        assert_eq!(labels.ready(), "No times.", "nothing to wait for");
    }

    #[tokio::test(start_paused = true)]
    async fn a_sentence_taken_from_a_draft_waits_for_its_timed_words() {
        let mut labels = Labels::default();
        labels.turns(&[turn(0.0, 9.0, 0)]);
        labels.text("Early bird.", false);
        assert_eq!(labels.ready(), "");
        assert_eq!(labels.due(), None);
        labels.words(&[word(0.0, 0.5, "Early"), word(0.5, 1.0, "bird.")]);
        labels.text("", true);
        assert_eq!(labels.ready(), "Speaker 1: Early bird.");
    }

    /// The commit may end before the last sentence its drafts agreed on.
    #[tokio::test(start_paused = true)]
    async fn an_early_sentence_past_the_commit_waits_for_its_own_words() {
        let mut labels = Labels::default();
        labels.turns(&[turn(0.0, 1.0, 0), turn(1.0, 9.0, 1)]);
        labels.text("One. Two.", false);
        labels.words(&[word(0.0, 0.9, "One.")]);
        labels.text("", true);
        assert_eq!(labels.ready(), "Speaker 1: One.");
        labels.words(&[word(1.1, 1.9, "Two.")]);
        labels.text("", true);
        assert_eq!(labels.ready(), "\nSpeaker 2: Two.");
    }

    #[tokio::test(start_paused = true)]
    async fn turns_between_the_words_and_their_text_change_nothing() {
        let mut labels = Labels::default();
        labels.words(&[word(0.0, 0.9, "One.")]);
        labels.turns(&[turn(0.0, 9.0, 0)]);
        assert_eq!(labels.ready(), "");
        labels.text("One.", true);
        assert_eq!(labels.ready(), "Speaker 1: One.");
    }

    /// A word the text spells another way is written with its neighbours, and
    /// is not mistaken for one further on.
    #[tokio::test(start_paused = true)]
    async fn a_word_the_text_lacks_loses_none_of_it() {
        let far = "and then some more words to fill up the line until the end";
        let mut labels = Labels::default();
        labels.turns(&[turn(0.0, 1.0, 0), turn(1.0, 9.0, 1)]);
        labels.words(&[word(0.0, 0.5, "end"), word(1.1, 1.5, "some")]);
        labels.text(far, true);
        assert_eq!(labels.rest() + &labels.end(), format!("Speaker 1: {far}\n"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_session_numbers_its_speakers_anew() {
        let mut labels = Labels::default();
        labels.turns(&[turn(0.0, 1.0, 0), turn(1.0, 2.0, 1)]);
        labels.words(&[word(0.0, 0.9, "One."), word(1.1, 1.9, "Two.")]);
        labels.text("One. Two.", true);
        let mut file = labels.rest() + &labels.end();
        labels.begin();
        labels.turns(&[turn(0.0, 1.0, 1)]);
        labels.words(&[word(0.0, 0.9, "Three.")]);
        labels.text("Three.", true);
        file += &(labels.rest() + &labels.end());
        assert_eq!(
            file,
            "Speaker 1: One.\nSpeaker 2: Two.\nSpeaker 1: Three.\n"
        );
    }
}
