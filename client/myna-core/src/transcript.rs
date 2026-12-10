//! The running transcript a caption shows: committed text, which never
//! changes, followed by the backend's current tentative hypothesis.
//! Pure: the caption runner feeds it a session's events, a caption surface
//! shows what [`Transcript::display`] says.

/// How revisions show: speed against steadiness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Revisions {
    /// Every draft at once, dimmed; it may be rewritten.
    #[default]
    Draft,
    /// Only draft words two hypotheses in a row agree on.
    Steady,
    /// Committed text only.
    Final,
}

/// How much committed text to keep. The overlay shows a few lines from the
/// end, so older text is only memory.
const KEEP_CHARS: usize = 4000;

#[derive(Default, Debug)]
pub struct Transcript {
    committed: String,
    /// The open item's committed text, replaced wholesale by its
    /// `completed` transcript.
    item: String,
    item_id: String,
    tentative: String,
    /// The draft before `tentative`, for [`Revisions::Steady`].
    previous: String,
    /// Committed text not yet taken by [`Transcript::take_committed`]. It
    /// grows by the same pieces `committed` and `item` do, joined the same
    /// way, but is never trimmed, so a writer sees every word the display
    /// ever commits.
    unsent: String,
    /// How much of `item` is in `unsent` or already taken.
    item_sent: usize,
    /// Something was committed before, so the next item joins with a space.
    sent_any: bool,
}

impl Transcript {
    /// A delta. Committed deltas extend the item verbatim: they carry their
    /// own leading space, and a streaming model may end one inside a word
    /// ("flav" + "or"). An unstable one replaces the hypothesis after them.
    pub fn delta(&mut self, item_id: &str, text: &str, unstable: bool) {
        self.enter(item_id);
        if unstable {
            self.previous = std::mem::replace(&mut self.tentative, text.trim().to_owned());
        } else {
            self.item.push_str(if self.item.is_empty() {
                text.trim_start()
            } else {
                text
            });
            self.tentative.clear();
            self.previous.clear();
            self.send_item();
        }
    }

    /// The item's terminal transcript, which supersedes its deltas. Text
    /// already taken is never taken back, but what the closing transcript
    /// has after it is always taken: the two are lined up by letters,
    /// ignoring case, spacing and punctuation. Answers true when they could
    /// not be lined up, and the whole closing transcript is taken after
    /// what was.
    pub fn completed(&mut self, item_id: &str, transcript: &str) -> bool {
        self.enter(item_id);
        let closing = transcript.trim();
        let lined_up = line_up(self.item.get(..self.item_sent).unwrap_or_default(), closing);
        self.item_sent = lined_up.unwrap_or(0);
        self.item = closing.to_owned();
        self.tentative.clear();
        self.previous.clear();
        self.send_item();
        self.close_item();
        lined_up.is_none()
    }

    /// The session ended with a draft the backend never committed: keep it
    /// as what was said, so the end of the last sentence is not lost.
    pub fn commit_draft(&mut self, item_id: &str) {
        let draft = std::mem::take(&mut self.tentative);
        self.previous.clear();
        if !draft.is_empty() {
            self.delta(item_id, &format!(" {draft}"), false);
        }
    }

    /// Move what the open item gained into `unsent`.
    fn send_item(&mut self) {
        let new = self.item.get(self.item_sent..).unwrap_or_default();
        if new.is_empty() {
            return;
        }
        if self.item_sent == 0
            && self.sent_any
            && !self.unsent.ends_with(char::is_whitespace)
            && spaced(&self.unsent, new)
        {
            self.unsent.push(' ');
        }
        self.unsent.push_str(new);
        self.item_sent = self.item.len();
        self.sent_any = true;
    }

    /// The committed text since the last call, as [`Transcript::display`]
    /// showed it: the same words in the same joins, with none of its
    /// trimming of old text.
    pub fn take_committed(&mut self) -> String {
        std::mem::take(&mut self.unsent)
    }

    fn enter(&mut self, item_id: &str) {
        if self.item_id != item_id {
            self.close_item();
            self.item_id = item_id.to_owned();
        }
    }

    fn close_item(&mut self) {
        let item = std::mem::take(&mut self.item);
        self.item_sent = 0;
        push_words(&mut self.committed, &item);
        self.item_id.clear();
        if self.committed.len() > KEEP_CHARS {
            let cut = self.committed.len() - KEEP_CHARS;
            let cut = (cut..self.committed.len())
                .find(|&i| self.committed.get(i..).is_some_and(|s| s.starts_with(' ')))
                .unwrap_or(cut);
            self.committed.drain(..cut);
            self.committed = self.committed.trim_start().to_owned();
        }
    }

    /// The text to show, split where the tentative tail starts.
    pub fn display(&self, revisions: Revisions) -> (String, usize) {
        let mut text = self.committed.clone();
        push_words(&mut text, &self.item);
        let stable = text.len();
        match revisions {
            Revisions::Draft => push_words(&mut text, &self.tentative),
            Revisions::Steady => {
                let agreed: Vec<&str> = self
                    .tentative
                    .split_whitespace()
                    .zip(self.previous.split_whitespace())
                    .take_while(|(a, b)| a == b)
                    .map(|(a, _)| a)
                    .collect();
                push_words(&mut text, &agreed.join(" "));
            }
            Revisions::Final => {}
        }
        (text, stable)
    }

    pub fn is_empty(&self) -> bool {
        self.committed.is_empty() && self.item.is_empty() && self.tentative.is_empty()
    }
}

/// Where in `closing` the text `sent` ends, when `closing` goes on from it.
fn line_up(sent: &str, closing: &str) -> Option<usize> {
    let key: Vec<char> = sent
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if key.is_empty() {
        return Some(0);
    }
    let mut matched = 0;
    for (at, c) in closing.char_indices() {
        if !c.is_alphanumeric() {
            continue;
        }
        for lower in c.to_lowercase() {
            if key.get(matched) != Some(&lower) {
                return None;
            }
            matched += 1;
        }
        if matched == key.len() {
            let end = at + c.len_utf8();
            let marks = sent
                .trim_end()
                .rsplit(|c: char| c.is_alphanumeric())
                .next()
                .unwrap_or_default();
            return Some(
                if closing.get(end..).is_some_and(|s| s.starts_with(marks)) {
                    end + marks.len()
                } else {
                    end
                },
            );
        }
    }
    None
}

fn push_words(into: &mut String, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if !into.is_empty() && spaced(into, text) {
        into.push(' ');
    }
    into.push_str(text);
}

/// Whether a space goes between `left` and `right`: not beside a script
/// written without spaces, nor its fullwidth marks, nor before a mark that
/// closes what `left` said.
fn spaced(left: &str, right: &str) -> bool {
    let bare = |c: char| {
        crate::word_diff::spaceless(c) || matches!(u32::from(c), 0x3000..=0x303F | 0xFF00..=0xFFEF)
    };
    let closing = |c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '\u{2026}'
        )
    };
    !(left.chars().next_back().is_some_and(bare)
        || right.chars().next().is_some_and(|c| bare(c) || closing(c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstable_hypotheses_replace_each_other() {
        let mut t = Transcript::default();
        t.delta("a", "We've also", true);
        t.delta("a", "We have also implemented", true);
        assert_eq!(
            t.display(Revisions::Draft),
            ("We have also implemented".into(), 0)
        );
    }

    #[test]
    fn completed_items_stay_and_the_next_one_follows() {
        let mut t = Transcript::default();
        t.delta("a", "hello", true);
        t.completed("a", "Hello there.");
        t.delta("b", "General", true);
        assert_eq!(
            t.display(Revisions::Draft),
            ("Hello there. General".into(), 12)
        );
    }

    #[test]
    fn committed_deltas_accumulate_before_the_tail() {
        let mut t = Transcript::default();
        t.delta("a", "One.", false);
        t.delta("a", "Two", true);
        t.delta("a", " Two.", false);
        assert_eq!(t.display(Revisions::Draft), ("One. Two.".into(), 9));
    }

    #[test]
    fn committed_pieces_join_without_invented_spaces() {
        let mut t = Transcript::default();
        for piece in [
            "Bring",
            " hundreds",
            " of thousand",
            "s",
            " of",
            " flav",
            "or.",
        ] {
            t.delta("a", piece, false);
        }
        assert_eq!(
            t.display(Revisions::Draft).0,
            "Bring hundreds of thousands of flavor."
        );
    }

    #[test]
    fn items_of_an_unspaced_script_join_without_a_space() {
        let mut t = Transcript::default();
        t.delta("a", "危害性。", false);
        t.delta("b", "一名观察者", false);
        t.delta("b", "形容。", true);
        assert_eq!(t.display(Revisions::Draft).0, "危害性。一名观察者形容。");
        assert_eq!(t.take_committed(), "危害性。一名观察者");
    }

    #[test]
    fn items_of_a_spaced_script_still_join_with_one() {
        let mut t = Transcript::default();
        t.delta("a", "Hello.", false);
        t.delta("b", "World.", false);
        assert_eq!(t.display(Revisions::Draft).0, "Hello. World.");
        assert_eq!(t.take_committed(), "Hello. World.");
    }

    #[test]
    fn an_item_that_only_closes_the_sentence_joins_without_a_space() {
        let mut t = Transcript::default();
        t.delta("a", "out of class", false);
        t.delta("b", ".", false);
        assert_eq!(t.display(Revisions::Draft).0, "out of class.");
    }

    #[test]
    fn a_new_item_closes_the_open_one() {
        let mut t = Transcript::default();
        t.delta("a", "First.", false);
        t.delta("b", "Second", true);
        assert_eq!(t.display(Revisions::Draft), ("First. Second".into(), 6));
    }

    #[test]
    fn steady_shows_only_what_two_drafts_agree_on() {
        let mut t = Transcript::default();
        t.delta("a", " Done.", false);
        t.delta("a", "We have also", true);
        t.delta("a", "We have always been", true);
        assert_eq!(t.display(Revisions::Steady), ("Done. We have".into(), 5));
        assert_eq!(t.display(Revisions::Final), ("Done.".into(), 5));
    }

    #[test]
    fn old_text_is_dropped_at_a_word() {
        let mut t = Transcript::default();
        for i in 0..2000 {
            t.completed(&i.to_string(), "word");
        }
        let (text, _) = t.display(Revisions::Draft);
        assert!(text.len() <= KEEP_CHARS && text.starts_with("word"));
    }

    #[test]
    fn old_text_goes_only_when_over_the_limit_and_the_newest_stays() {
        let mut t = Transcript::default();
        for i in 0..2000 {
            t.completed(&i.to_string(), &format!("w{i}"));
        }
        let (text, _) = t.display(Revisions::Final);
        assert!(text.ends_with("w1999"));
        assert!(
            (KEEP_CHARS - 8..=KEEP_CHARS).contains(&text.len()),
            "{}",
            text.len()
        );

        let exact = format!("{}abcde", "abcd ".repeat(KEEP_CHARS / 5 - 1));
        assert_eq!(exact.len(), KEEP_CHARS);
        let mut t = Transcript::default();
        t.completed("a", &exact);
        assert_eq!(t.display(Revisions::Final).0, exact);

        let mut t = Transcript::default();
        t.completed("a", &"abcd ".repeat(2 * KEEP_CHARS / 5));
        let (text, _) = t.display(Revisions::Final);
        assert!((KEEP_CHARS - 5..=KEEP_CHARS).contains(&text.len()));
    }

    #[test]
    fn a_space_is_not_added_beside_one_unspaced_script_word() {
        let mut t = Transcript::default();
        t.delta("a", "Hello.", false);
        t.delta("b", "世界。", false);
        t.delta("c", "Bye.", false);
        assert_eq!(t.display(Revisions::Final).0, "Hello.世界。Bye.");
        assert_eq!(t.take_committed(), "Hello.世界。Bye.");
    }

    #[test]
    fn a_committed_piece_of_a_new_item_does_not_glue_to_the_last_word() {
        let mut t = Transcript::default();
        t.delta("a", "First.", false);
        t.delta("b", "Second", false);
        assert_eq!(t.display(Revisions::Draft), ("First. Second".into(), 13));
    }

    #[test]
    fn taken_text_is_what_the_display_commits() {
        let mut t = Transcript::default();
        t.delta("a", " Bring", false);
        t.delta("a", " thousand", false);
        t.delta("a", "s of flav", false);
        assert_eq!(t.take_committed(), "Bring thousands of flav");
        t.delta("a", "or.", false);
        t.delta("b", " Next", false);
        t.delta("b", " one", true);
        assert_eq!(t.take_committed(), "or. Next");
        assert_eq!(t.take_committed(), "");
        assert_eq!(
            t.display(Revisions::Final).0,
            "Bring thousands of flavor. Next"
        );
    }

    #[test]
    fn a_closing_transcript_that_goes_on_adds_only_the_rest() {
        let mut t = Transcript::default();
        t.delta("a", "Hello there", false);
        assert_eq!(t.take_committed(), "Hello there");
        assert!(!t.completed("a", "Hello there, friend."));
        assert_eq!(t.take_committed(), ", friend.");
        assert!(!t.completed("b", "Alone."));
        assert_eq!(t.take_committed(), " Alone.");
        assert_eq!(t.display(Revisions::Final).0, "Hello there, friend. Alone.");
    }

    #[test]
    fn a_closing_transcript_that_recases_taken_words_adds_what_follows() {
        let mut t = Transcript::default();
        t.delta("a", "hello ther", false);
        assert_eq!(t.take_committed(), "hello ther");
        assert!(!t.completed("a", "Hello there. How are you?"));
        assert_eq!(t.take_committed(), "e. How are you?");
        assert_eq!(t.display(Revisions::Final).0, "Hello there. How are you?");
        t.delta("b", "Next", false);
        assert_eq!(t.take_committed(), " Next");
    }

    #[test]
    fn taken_marks_are_not_taken_twice() {
        let mut t = Transcript::default();
        t.delta("a", "hello there.", false);
        t.take_committed();
        assert!(!t.completed("a", "Hello there. Bye."));
        assert_eq!(t.take_committed(), " Bye.");
    }

    #[test]
    fn a_closing_transcript_that_cannot_be_lined_up_is_taken_after_the_rest() {
        let mut t = Transcript::default();
        t.delta("a", "hello thre", false);
        t.take_committed();
        assert!(t.completed("a", "Goodbye now."));
        assert_eq!(t.take_committed(), " Goodbye now.");
    }

    #[test]
    fn a_closing_transcript_alone_is_taken_whole() {
        let mut t = Transcript::default();
        t.delta("a", "partial", true);
        assert!(!t.completed("a", " All of it. "));
        assert_eq!(t.take_committed(), "All of it.");
    }

    #[test]
    fn trimmed_old_text_was_still_taken() {
        let mut t = Transcript::default();
        let mut all = String::new();
        for i in 0..2000 {
            t.completed(&i.to_string(), "word");
            all.push_str(&t.take_committed());
        }
        assert!(t.display(Revisions::Final).0.len() <= KEEP_CHARS);
        assert_eq!(all.split(' ').count(), 2000);
    }

    #[test]
    fn nothing_is_empty_and_any_text_is_not() {
        let mut t = Transcript::default();
        assert!(t.is_empty());
        t.delta("a", "hi", true);
        assert!(!t.is_empty());
    }

    #[test]
    fn a_draft_left_at_the_end_is_kept_as_said() {
        let mut t = Transcript::default();
        t.delta("a", "They were", true);
        t.commit_draft("a");
        assert_eq!(t.display(Revisions::Draft), ("They were".into(), 9));
        assert_eq!(t.take_committed(), "They were");
        t.delta("b", "Next", true);
        t.commit_draft("b");
        assert_eq!(t.take_committed(), " Next");
        t.commit_draft("b");
        assert_eq!(t.take_committed(), "");
    }
}
