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

/// How much committed text to show. It is published again with every draft;
/// older text is for [`Transcript::take_trimmed`].
const KEEP_CHARS: usize = 4000;
/// How far on the next space is looked for when old text is cut: none that
/// near means a script that writes without them.
const LONGEST_WORD: usize = 40;

#[derive(Default, Debug)]
pub struct Transcript {
    committed: String,
    /// What was cut from the start of `committed` and not yet taken.
    trimmed: String,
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
    /// The words of draft sentences taken as committed before the backend
    /// committed them, lower case with letters and digits only, until its
    /// commits have covered them.
    early: Vec<String>,
    /// What `early` added to the end of `item`, as it reads there.
    early_raw: String,
}

impl Transcript {
    /// A delta. Committed deltas extend the item verbatim: they carry their
    /// own leading space, and a streaming model may end one inside a word
    /// ("flav" + "or"). An unstable one replaces the hypothesis after them.
    pub fn delta(&mut self, item_id: &str, text: &str, unstable: bool) {
        self.enter(item_id);
        if unstable {
            let draft = self.past_early(text.trim()).0.trim().to_owned();
            self.previous = std::mem::replace(&mut self.tentative, draft);
        } else {
            let (rest, early) = self.past_early(text);
            let covered = text.get(..text.len() - rest.len()).unwrap_or_default();
            self.cover_early(&early, covered);
            let text = rest;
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
        let early = std::mem::take(&mut self.early_raw);
        let sent = self.item_sent.saturating_sub(early.len());
        let lined_up = line_up(self.item.get(..sent).unwrap_or_default(), closing);
        // Words taken early are in the closing transcript too, as the model
        // finally heard them.
        self.item_sent = lined_up.map_or(0, |at| {
            let rest = closing.get(at..).unwrap_or_default();
            let (after, _) = self.past_early(rest);
            closing.len() - after.len()
        });
        self.early.clear();
        closing.clone_into(&mut self.item);
        self.tentative.clear();
        self.previous.clear();
        self.send_item();
        self.close_item();
        lined_up.is_none()
    }

    /// Take the sentences `closed` finds in the draft as committed already,
    /// when the last two hypotheses agree on them, so a reader need not wait
    /// for the backend's commit. The backend's commit, when it comes, adds
    /// only what follows them. True when any were taken.
    pub fn settle_agreed(&mut self, closed: impl Fn(&str) -> Vec<String>) -> bool {
        let (now, before) = (closed(&self.tentative), closed(&self.previous));
        let agreed = now.iter().zip(&before).take_while(|(a, b)| a == b).count();
        let end = |text: &str| {
            let mut at = 0;
            for sentence in now.iter().take(agreed) {
                at += text.get(at..)?.find(sentence.as_str())? + sentence.len();
            }
            Some(at)
        };
        let (Some(cut), Some(cut_before)) = (end(&self.tentative), end(&self.previous)) else {
            return false;
        };
        if agreed == 0 {
            return false;
        }
        let taken: String = self.tentative.drain(..cut).collect();
        self.previous.drain(..cut_before);
        self.tentative = self.tentative.trim_start().to_owned();
        self.previous = self.previous.trim_start().to_owned();
        self.early.extend(words(&taken).map(|(_, word)| word));
        let text = format!(" {}", taken.trim());
        let added = if self.item.is_empty() {
            text.trim_start()
        } else {
            &text
        };
        self.early_raw.push_str(added);
        self.item.push_str(added);
        self.send_item();
        true
    }

    /// A commit covered the start of what was taken early, and leaves
    /// `left` of it: the item takes the backend's own words for it, so its
    /// closing transcript lines up with the item however the drafts
    /// spelt them. What it covers counts as taken already.
    fn cover_early(&mut self, left: &[String], backend: &str) {
        let covered = self.early.len() - left.len();
        let keep = words(&self.early_raw)
            .nth(covered.saturating_sub(1))
            .map_or(0, |(end, _)| end);
        if covered > 0 {
            let before = self.item.len().saturating_sub(self.early_raw.len());
            let mut item = self.item.get(..before).unwrap_or_default().to_owned();
            push_words(&mut item, backend);
            item.push_str(self.early_raw.get(keep..).unwrap_or_default());
            self.item_sent = item.len();
            self.item = item;
            self.early_raw = self.early_raw.get(keep..).unwrap_or_default().to_owned();
        }
        self.early = left.to_vec();
        if self.early.is_empty() {
            self.early_raw.clear();
        }
    }

    /// `text`, a backend hypothesis or commit, without the start of it that
    /// holds what was taken early, and the words of that still to be covered.
    /// The two are lined up word by word, so a name the commit spells
    /// otherwise or a word it drops does not shift what follows.
    fn past_early<'a>(&self, text: &'a str) -> (&'a str, Vec<String>) {
        if self.early.is_empty() {
            return (text, Vec::new());
        }
        let heard: Vec<(usize, String)> = words(text).collect();
        let early = &self.early;
        let nearest = |len: usize, cost: &dyn Fn(usize) -> f32| {
            (len.saturating_sub(3)..=len + 3)
                .map(|k| (k, cost(k)))
                .min_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                .map_or(len, |(k, _)| k)
        };
        let (skip, covered) = if heard.len() >= early.len() {
            let k = nearest(early.len(), &|k| {
                distance(early, heard.iter().take(k).map(|(_, w)| w.as_str()))
            })
            .min(heard.len());
            (k, early.len())
        } else {
            let j = nearest(heard.len(), &|j| {
                distance(early.iter().take(j), heard.iter().map(|(_, w)| w.as_str()))
            })
            .min(early.len());
            (heard.len(), j)
        };
        let rest = match skip.checked_sub(1).and_then(|k| heard.get(k)) {
            Some((end, _)) => text.get(*end..).unwrap_or_default(),
            None => text,
        };
        (rest, early.iter().skip(covered).cloned().collect())
    }

    /// The session ended with a draft the backend never committed: keep it
    /// as what was said, so the end of the last sentence is not lost.
    pub fn commit_draft(&mut self, item_id: &str) {
        let draft = std::mem::take(&mut self.tentative);
        self.previous.clear();
        self.early.clear();
        self.early_raw.clear();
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

    /// The text that left the start of [`Transcript::display`] since the last
    /// call.
    pub fn take_trimmed(&mut self) -> String {
        std::mem::take(&mut self.trimmed)
    }

    fn enter(&mut self, item_id: &str) {
        if self.item_id != item_id {
            self.close_item();
            item_id.clone_into(&mut self.item_id);
        }
    }

    fn close_item(&mut self) {
        let item = std::mem::take(&mut self.item);
        self.item_sent = 0;
        self.early.clear();
        self.early_raw.clear();
        push_words(&mut self.committed, &item);
        self.item_id.clear();
        if self.committed.len() > KEEP_CHARS {
            let cut = self.committed.len() - KEEP_CHARS;
            let cut = (cut..self.committed.len())
                .find(|&i| self.committed.is_char_boundary(i))
                .unwrap_or(self.committed.len());
            // From a whole word, where the script puts spaces between them.
            let word = self
                .committed
                .get(cut..)
                .and_then(|kept| {
                    let mut near = kept.char_indices().take(LONGEST_WORD);
                    near.find(|(_, c)| c.is_whitespace())
                })
                .map_or(0, |(at, _)| at);
            let old: String = self.committed.drain(..cut + word).collect();
            push_words(&mut self.trimmed, &old);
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

/// The words of `text`, lower case with letters and digits only, each with
/// where it ends: marks on their own are no words.
fn words(text: &str) -> impl Iterator<Item = (usize, String)> + '_ {
    let mut at = 0;
    text.split_inclusive(char::is_whitespace)
        .filter_map(move |piece| {
            at += piece.len();
            let word: String = letters(piece).collect();
            (!word.is_empty()).then(|| (at - (piece.len() - piece.trim_end().len()), word))
        })
}

fn letters(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
}

/// How far apart two runs of words are: a word that is missing costs one,
/// one spelt a little otherwise a third.
fn distance<'a>(
    a: impl IntoIterator<Item = &'a String>,
    b: impl IntoIterator<Item = &'a str>,
) -> f32 {
    let a: Vec<&str> = a.into_iter().map(String::as_str).collect();
    let b: Vec<&str> = b.into_iter().collect();
    let near = |x: &str, y: &str| {
        if x == y {
            0.0
        } else if x.chars().count().min(y.chars().count()) >= 4 && edits(x, y) <= 2 {
            0.3
        } else {
            1.0
        }
    };
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "word index to f32 edit-distance cost"
    )]
    let mut row: Vec<f32> = (0..=b.len()).map(|j| j as f32).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diag = row.first().copied().unwrap_or_default();
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "word index to f32 edit-distance cost"
        )]
        let mut left = (i + 1) as f32;
        if let Some(first) = row.first_mut() {
            *first = left;
        }
        for (y, cell) in b.iter().zip(row.iter_mut().skip(1)) {
            let up = *cell;
            left = (diag + near(x, y)).min(up + 1.0).min(left + 1.0);
            *cell = left;
            diag = up;
        }
    }
    row.last().copied().unwrap_or_default()
}

/// The letter edits between two words.
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diag = row.first().copied().unwrap_or_default();
        let mut left = i + 1;
        if let Some(first) = row.first_mut() {
            *first = left;
        }
        for (y, cell) in b.iter().zip(row.iter_mut().skip(1)) {
            let up = *cell;
            left = (diag + usize::from(x != y)).min(up + 1).min(left + 1);
            *cell = left;
            diag = up;
        }
    }
    row.last().copied().unwrap_or_default()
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

/// Add `text` after `into`, with the space its script wants between them.
pub fn push_words(into: &mut String, text: &str) {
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

    /// The sentences of `text` that something follows, split at full stops.
    fn closed(text: &str) -> Vec<String> {
        let mut parts: Vec<&str> = text.split_inclusive(". ").collect();
        parts.pop();
        parts.iter().map(|p| p.trim().to_owned()).collect()
    }

    fn draft(t: &mut Transcript, text: &str) {
        t.delta("a", text, true);
    }

    /// A reader should not wait for the backend's commit: sentences two
    /// hypotheses in a row agree on, with more words after them, are taken.
    #[test]
    fn old_text_without_spaces_is_trimmed_between_characters() {
        for lead in ["", "a", "ab"] {
            let mut t = Transcript::default();
            let said = format!("{lead}{}", "\u{96ea}".repeat(KEEP_CHARS));
            t.completed("1", &said);
            let (text, _) = t.display(Revisions::Draft);
            assert!(said.ends_with(&text));
            assert_eq!(t.take_trimmed() + &text, said);
            assert!(
                (KEEP_CHARS - 3..=KEEP_CHARS).contains(&text.len()),
                "{}",
                text.len()
            );
        }
        // One space far on is not where the words start.
        let mut t = Transcript::default();
        t.completed("1", &format!("{} end", "\u{96ea}".repeat(KEEP_CHARS)));
        assert!(t.display(Revisions::Draft).0.len() > KEEP_CHARS - 4);
    }

    #[test]
    fn sentences_two_drafts_agree_on_are_taken_before_the_commit() {
        let mut t = Transcript::default();
        draft(&mut t, "Hello there. How are");
        assert!(
            !t.settle_agreed(closed),
            "one hypothesis agrees with nothing"
        );
        draft(&mut t, "Hello there. How are you? Fine");
        assert!(t.settle_agreed(closed));
        assert_eq!(t.take_committed(), "Hello there.");
        assert_eq!(
            t.display(Revisions::Draft),
            ("Hello there. How are you? Fine".into(), 12)
        );
        assert!(!t.settle_agreed(closed), "taken once");
    }

    #[test]
    fn drafts_that_still_hold_the_sentences_taken_show_only_what_follows() {
        let mut t = Transcript::default();
        draft(&mut t, "Hello there. How are");
        draft(&mut t, "Hello there. How are you. Fine");
        t.settle_agreed(closed);
        draft(&mut t, "Hello there. How are you. Fine and");
        assert_eq!(
            t.display(Revisions::Draft),
            ("Hello there. How are you. Fine and".into(), 12)
        );
        assert!(t.settle_agreed(closed));
        assert_eq!(t.take_committed().trim(), "Hello there. How are you.");
    }

    #[test]
    fn a_closing_transcript_lines_up_with_words_the_drafts_spelt_differently() {
        let mut t = Transcript::default();
        draft(&mut t, "Ask Moral. How are");
        draft(&mut t, "Ask Moral. How are you. Fine");
        t.settle_agreed(closed);
        assert_eq!(t.take_committed().trim(), "Ask Moral.");
        t.delta("a", " Ask Morel. How are you.", false);
        assert_eq!(t.take_committed().trim(), "How are you.");
        assert!(!t.completed("a", "Ask Morel. How are you. Fine."));
        assert_eq!(t.take_committed().trim(), "Fine.");
    }

    #[test]
    fn a_closing_transcript_follows_sentences_no_commit_has_covered() {
        let mut t = Transcript::default();
        draft(&mut t, "Ask Moral. How are");
        draft(&mut t, "Ask Moral. How are you. Fine");
        t.settle_agreed(closed);
        t.take_committed();
        assert!(!t.completed("a", "Ask Morel. How are you. Fine."));
        assert_eq!(t.take_committed().trim(), "How are you. Fine.");
    }

    #[test]
    fn a_sentence_the_drafts_reword_is_not_taken() {
        let mut t = Transcript::default();
        draft(&mut t, "Hello their. How are");
        draft(&mut t, "Hello there. How are you");
        assert!(!t.settle_agreed(closed));
        assert_eq!(t.take_committed(), "");
    }

    #[test]
    fn the_commit_adds_only_what_follows_the_sentences_already_taken() {
        let mut t = Transcript::default();
        draft(&mut t, "Hello there. How are");
        draft(&mut t, "Hello there. How are you? Fine");
        t.settle_agreed(closed);
        assert_eq!(t.take_committed(), "Hello there.");
        t.delta("a", " Hello there. How are you?", false);
        assert_eq!(t.take_committed().trim(), "How are you?");
        t.delta("a", " Fine.", false);
        assert_eq!(t.take_committed().trim(), "Fine.");
        assert_eq!(
            t.display(Revisions::Final).0,
            "Hello there. How are you? Fine."
        );
    }

    #[test]
    fn a_commit_that_words_them_differently_is_cut_by_their_word_count() {
        let mut t = Transcript::default();
        draft(&mut t, "We have twenty one. How are");
        draft(&mut t, "We have twenty one. How are you? Fine");
        t.settle_agreed(closed);
        t.take_committed();
        t.delta("a", " We have 21 cats. How are you?", false);
        assert_eq!(t.take_committed().trim(), "How are you?");
    }

    #[test]
    fn a_commit_that_stops_inside_the_sentences_taken_waits_for_the_rest() {
        let mut t = Transcript::default();
        draft(&mut t, "One two. Three four. Five");
        draft(&mut t, "One two. Three four. Five six");
        t.settle_agreed(closed);
        assert_eq!(t.take_committed(), "One two. Three four.");
        t.delta("a", " One two.", false);
        assert_eq!(t.take_committed(), "");
        t.delta("a", " Three four. Five six.", false);
        assert_eq!(t.take_committed().trim(), "Five six.");
    }

    #[test]
    fn a_commit_that_covers_the_start_swaps_in_its_words_and_keeps_the_rest() {
        let mut t = Transcript::default();
        draft(&mut t, "Ask Moral. Three four. Five");
        draft(&mut t, "Ask Moral. Three four. Five six");
        t.settle_agreed(closed);
        t.delta("a", " Ask Morel.", false);
        assert_eq!(t.display(Revisions::Final).0, "Ask Morel. Three four.");
        t.delta("a", " Three four. Five six.", false);
        assert_eq!(
            t.display(Revisions::Final).0,
            "Ask Morel. Three four. Five six."
        );
    }

    #[test]
    fn a_commit_that_covers_none_of_the_words_taken_leaves_them_alone() {
        let mut t = Transcript::default();
        draft(&mut t, "Hello there. How are");
        draft(&mut t, "Hello there. How are you? Fine");
        t.settle_agreed(closed);
        t.delta("a", " ", false);
        assert_eq!(t.display(Revisions::Final).0, "Hello there.");
    }

    #[test]
    fn words_that_are_missing_cost_one_and_near_spellings_a_third() {
        let owned = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let cost = |a: &[&str], b: &[&str]| distance(&owned(a), b.iter().copied());
        assert_eq!(cost(&["one", "two"], &["one", "two"]), 0.0);
        assert_eq!(cost(&["one", "two"], &[]), 2.0);
        assert_eq!(cost(&[], &["one", "two", "six"]), 3.0);
        assert_eq!(cost(&["one", "two"], &["one"]), 1.0);
        assert_eq!(cost(&["moral"], &["morel"]), 0.3);
        assert_eq!(cost(&["abcd"], &["abef"]), 0.3, "two edits is still near");
        assert_eq!(
            cost(&["abcd"], &["aefg"]),
            1.0,
            "three edits is another word"
        );
        assert_eq!(
            cost(&["cat"], &["cats"]),
            1.0,
            "a short word is another word"
        );
        assert_eq!(cost(&["abcd"], &["abcdefgh"]), 1.0);
        assert_eq!(cost(&["x", "y"], &["z", "w"]), 2.0);
        assert_eq!(cost(&["one", "two", "six"], &["one", "six"]), 1.0);
    }

    #[test]
    fn the_letter_edits_between_two_words_are_counted() {
        assert_eq!(edits("", ""), 0);
        assert_eq!(edits("same", "same"), 0);
        assert_eq!(edits("", "abc"), 3);
        assert_eq!(edits("abc", ""), 3);
        assert_eq!(edits("abcd", "abxd"), 1);
        assert_eq!(edits("kitten", "sitting"), 3);
        assert_eq!(edits("flaw", "lawn"), 2);
        assert_eq!(edits("sunday", "saturday"), 3);
        assert_eq!(
            edits("saturday", "sunday"),
            3,
            "a longer word loses letters"
        );
        assert_eq!(edits("abcd", "abc"), 1);
        assert_eq!(edits("abcdef", "ab"), 4);
    }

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
