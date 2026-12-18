//! What the captions said before the words they show: the scrollback.
//!
//! Kept in memory only, up to a number of characters the user chose. The
//! captions republish their text with every draft, so the past never travels
//! with it: an overlay asks for it, a page at a time, when someone scrolls
//! up. Pages are found by a count that only grows, so one asked for while
//! more is being said is still the one that was meant.

use std::collections::VecDeque;

use myna_core::diarization::CaptionSpeakerTurn;
use serde::Serialize;

/// The most characters in one entry, and what a page is filled up to. Few
/// enough that a shell lays one out within a frame.
const PAGE_CHARS: usize = 1500;

/// Words one speaker said, or nobody in particular.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Said {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker: Option<u32>,
    pub text: String,
}

/// Some of the past, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Page {
    pub said: Vec<Said>,
    /// What to ask for to get the page before this one; 0 when there is none.
    pub before: u64,
}

#[derive(Debug, Default)]
pub struct Past {
    said: VecDeque<Said>,
    chars: usize,
    /// How many entries there ever were: `said` holds the last of them.
    end: u64,
}

impl Past {
    /// The count that asks for the newest page.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Keep `text`, the start of what was shown, under the speakers that
    /// `turns` gave it there. At most `limit` characters stay in all.
    pub fn push(&mut self, text: &str, turns: &[CaptionSpeakerTurn], limit: usize) {
        let mut at = 0;
        for turn in turns {
            let end = turn.end.min(text.len());
            let start = turn.start.clamp(at, end.max(at));
            // Words between two turns are nobody's in particular.
            self.add(text.get(at..start), None);
            self.add(text.get(start..end), Some(turn.speaker));
            at = at.max(end);
        }
        self.add(text.get(at..), None);
        while self.chars > limit {
            let Some(oldest) = self.said.pop_front() else {
                break;
            };
            self.chars -= oldest.text.chars().count();
        }
    }

    fn add(&mut self, text: Option<&str>, speaker: Option<u32>) {
        let mut rest = text.unwrap_or_default().trim();
        while !rest.is_empty() {
            let cut = match rest.char_indices().nth(PAGE_CHARS) {
                // At a space, unless the script has none.
                Some((at, _)) => rest
                    .get(..at)
                    .and_then(|head| head.rfind(char::is_whitespace))
                    .filter(|space| *space > at / 2)
                    .unwrap_or(at),
                None => rest.len(),
            };
            let (head, tail) = rest.split_at(cut);
            self.chars += head.chars().count();
            self.end += 1;
            self.said.push_back(Said {
                speaker,
                text: head.trim_end().to_owned(),
            });
            rest = tail.trim_start();
        }
    }

    /// The page that ends where the count `before` stood.
    pub fn page(&self, before: u64) -> Page {
        let kept = u64::try_from(self.said.len()).unwrap_or(u64::MAX);
        let first = self.end - kept;
        let mut at = before.clamp(first, self.end);
        let mut said = VecDeque::new();
        let mut chars = 0;
        while at > first {
            let Some(entry) = usize::try_from(at - 1 - first)
                .ok()
                .and_then(|i| self.said.get(i))
            else {
                break;
            };
            chars += entry.text.chars().count();
            if !said.is_empty() && chars > PAGE_CHARS {
                break;
            }
            said.push_front(entry.clone());
            at -= 1;
        }
        Page {
            said: said.into(),
            before: if at > first { at } else { 0 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(speaker: u32, start: usize, end: usize) -> CaptionSpeakerTurn {
        CaptionSpeakerTurn {
            speaker,
            start,
            end,
        }
    }

    fn all(past: &Past) -> Vec<Said> {
        let (mut said, mut before) = (Vec::new(), past.end());
        while before > 0 {
            let page = past.page(before);
            let chars: usize = page.said.iter().map(|s| s.text.chars().count()).sum();
            assert!(chars <= PAGE_CHARS);
            assert!(page.before < before, "every page goes further back");
            said.splice(0..0, page.said);
            before = page.before;
        }
        said
    }

    #[test]
    fn the_past_keeps_who_said_what() {
        let mut past = Past::default();
        past.push("Hi there. Yes. And", &[turn(1, 0, 9), turn(2, 10, 14)], 100);
        let said: Vec<_> = all(&past)
            .into_iter()
            .map(|s| (s.speaker, s.text))
            .collect();
        assert_eq!(
            said,
            [
                (Some(1), "Hi there.".to_owned()),
                (Some(2), "Yes.".to_owned()),
                (None, "And".to_owned())
            ]
        );
        // A turn that goes on past what is kept now.
        past.push("more", &[turn(2, 0, 40)], 100);
        assert_eq!(all(&past).last().unwrap().speaker, Some(2));
    }

    #[test]
    fn pages_walk_back_over_everything_and_stay_put_while_more_is_said() {
        let mut past = Past::default();
        for n in 0..500 {
            past.push(&format!("Sentence number {n}."), &[], 100_000);
        }
        assert_eq!(all(&past).len(), 500);
        let asked = past.end();
        let page = past.page(asked);
        past.push("Newer.", &[], 100_000);
        assert_eq!(past.page(asked), page);
    }

    #[test]
    fn the_oldest_goes_first_and_the_limit_holds() {
        let mut past = Past::default();
        for n in 0..1000 {
            past.push(&format!("Sentence number {n}."), &[], 2_000);
        }
        let said = all(&past);
        assert!(past.chars <= 2_000 && past.chars > 1_900);
        assert_eq!(said.last().unwrap().text, "Sentence number 999.");
        // What was asked for has gone meanwhile.
        assert_eq!(past.page(3), Page::default());
        past.push("x", &[], 0);
        assert_eq!(all(&past), []);
    }

    #[test]
    fn a_long_text_is_split_at_spaces_or_between_characters() {
        let mut past = Past::default();
        past.push(&"word ".repeat(1000), &[], 100_000);
        assert!(all(&past).iter().all(|s| s.text.ends_with("word")));
        let mut past = Past::default();
        let said = "\u{96ea}".repeat(4000);
        past.push(&said, &[], 100_000);
        let back: String = all(&past).into_iter().map(|s| s.text).collect();
        assert_eq!(back, said);
    }
}
