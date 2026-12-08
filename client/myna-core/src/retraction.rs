//! A spoken retraction: "scratch that" takes back the sentence before it.
//!
//! One definition for the step that applies it (`myna-text`) and for the
//! check that lets an edit drop what it retracts, however long: both read
//! the same tokens the same way. The cues are English; text in another
//! language has none of these words in a cue's place.

const CUES: &[&str] = &["scratch", "strike", "delete"];
/// Words said before a cue that belong to it, not to the retracted text.
const LEAD_INS: &[&str] = &[
    "sorry", "no", "wait", "actually", "oh", "okay", "ok", "um", "uh", "hmm",
];
/// Words whose full stop does not end a sentence.
const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "st", "vs", "etc", "e.g", "i.e", "approx",
];
const MARKS: &[char] = &['.', ',', ';', ':', '!', '?', '\u{2026}'];
const CLOSERS: &[char] = &['"', '\'', ')', ']', '\u{201d}', '\u{2019}'];

fn bare(token: &str) -> String {
    token
        .trim_matches(|c: char| {
            MARKS.contains(&c) || CLOSERS.contains(&c) || "\"'([\u{201c}\u{2018}".contains(c)
        })
        .to_lowercase()
}

fn marked(token: &str) -> bool {
    token.trim_end_matches(CLOSERS).ends_with(MARKS)
}

fn ends_sentence(token: &str) -> bool {
    let token = token.trim_end_matches(CLOSERS);
    token.ends_with(['!', '?', '\u{2026}'])
        || (token.ends_with('.') && !ABBREVIATIONS.contains(&bare(token).as_str()))
}

/// Which of `tokens` (whitespace-separated words) survive their retractions.
///
/// A cue is "scratch that", "strike that" or "delete that" that starts a
/// clause (the text begins, or the word before ends in a mark, once the
/// lead-ins "sorry" or "no wait" are set aside) and ends one (a mark on
/// "that", or the end of the text); "scratch that itch" is no cue. It takes
/// back the words said since the last sentence end, or, when there are
/// none, the sentence before it, or everything said when none ended.
pub fn keep(tokens: &[&str]) -> Vec<bool> {
    let mut kept: Vec<usize> = Vec::with_capacity(tokens.len());
    let mut at = 0;
    while let Some(&token) = tokens.get(at) {
        let ends_clause = |that: &str| marked(that);
        let cue = tokens.get(at + 1).copied().filter(|that| {
            CUES.contains(&bare(token).as_str())
                && bare(that) == "that"
                && (ends_clause(that) || at + 2 == tokens.len())
        });
        let Some(_) = cue else {
            kept.push(at);
            at += 1;
            continue;
        };
        let sentence_start = |end: usize| {
            (0..end)
                .rev()
                .find(|&k| {
                    kept.get(k)
                        .and_then(|&i| tokens.get(i))
                        .is_some_and(|t| ends_sentence(t))
                })
                .map_or(0, |k| k + 1)
        };
        let is_lead_in = |&i: &usize| {
            tokens
                .get(i)
                .is_some_and(|t| LEAD_INS.contains(&bare(t).as_str()))
        };
        let mut start = kept.len();
        while start > 0
            && kept
                .get(start - 1)
                .and_then(|&i| tokens.get(i))
                .is_some_and(|t| LEAD_INS.contains(&bare(t).as_str()) && !ends_sentence(t))
        {
            start -= 1;
        }
        // A sentence of lead-ins alone ("Sorry.") belongs to the cue after it.
        while start > 0
            && kept
                .get(start - 1)
                .and_then(|&i| tokens.get(i))
                .is_some_and(|t| ends_sentence(t))
        {
            let from = sentence_start(start - 1);
            if kept
                .get(from..start)
                .is_some_and(|run| run.iter().all(is_lead_in))
            {
                start = from;
            } else {
                break;
            }
        }
        let clause_start = start == 0
            || kept
                .get(start - 1)
                .and_then(|&i| tokens.get(i))
                .is_some_and(|t| marked(t));
        if !clause_start {
            kept.push(at);
            at += 1;
            continue;
        }
        let mut from = sentence_start(start);
        if from == start {
            from = sentence_start(from.saturating_sub(1));
        }
        kept.truncate(from);
        at += 2;
    }
    let mut mask = vec![false; tokens.len()];
    for i in kept {
        if let Some(slot) = mask.get_mut(i) {
            *slot = true;
        }
    }
    mask
}

/// Whether `sentence` opens with a cue, past its lead-ins, so the cue
/// takes back the sentence before it rather than words of its own.
pub fn takes_back_previous(sentence: &str) -> bool {
    let tokens: Vec<&str> = sentence.split_whitespace().collect();
    let lead = tokens
        .iter()
        .take_while(|t| LEAD_INS.contains(&bare(t).as_str()) && !ends_sentence(t))
        .count();
    match tokens.get(lead..) {
        Some([cue, that, rest @ ..]) => {
            CUES.contains(&bare(cue).as_str())
                && bare(that) == "that"
                && (marked(that) || rest.is_empty())
        }
        _ => false,
    }
}

/// Whether `sentence` is nothing but lead-ins ("Sorry.", "Oh, sorry."),
/// which a cue after it may still claim.
pub fn lead_in_only(sentence: &str) -> bool {
    let mut tokens = sentence.split_whitespace().peekable();
    tokens.peek().is_some() && tokens.all(|t| LEAD_INS.contains(&bare(t).as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> String {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let mask = keep(&tokens);
        tokens
            .iter()
            .zip(mask)
            .filter_map(|(t, k)| k.then_some(*t))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_sentence_before_the_cue_goes_with_it() {
        assert_eq!(
            run("It ships in plugins bad. Sorry, scratch that. It's in plugins good."),
            "It's in plugins good."
        );
        assert_eq!(
            run("Fine. It is red. Strike that. It is blue."),
            "Fine. It is blue."
        );
        assert_eq!(run("One. Two. No wait, delete that. Three."), "One. Three.");
    }

    #[test]
    fn words_said_since_the_last_sentence_end_are_the_retracted_ones() {
        assert_eq!(
            run("Fine. It is red, scratch that. It is blue."),
            "Fine. It is blue."
        );
        assert_eq!(
            run("Fine. It is red scratch that, it is blue."),
            "Fine. It is red scratch that, it is blue."
        );
    }

    #[test]
    fn with_no_sentence_end_before_it_everything_said_goes() {
        assert_eq!(run("It ships bad, sorry, scratch that. Good."), "Good.");
        assert_eq!(run("Hello there. Scratch that."), "");
        assert_eq!(run("Scratch that. Hello."), "Hello.");
    }

    #[test]
    fn a_cue_word_used_literally_is_no_cue() {
        for text in [
            "Scratch that itch is hard to reach.",
            "Please don't delete that.",
            "I had to scratch that.",
            "Strike that balance.",
        ] {
            assert_eq!(run(text), text);
        }
    }

    #[test]
    fn an_abbreviation_does_not_end_the_sentence() {
        assert_eq!(run("Ask Dr. Smith about it. Scratch that. Fine."), "Fine.");
    }

    #[test]
    fn two_cues_in_a_row_take_two_sentences() {
        assert_eq!(run("A. B. C. Scratch that. Scratch that. D."), "A. D.");
    }

    const HEARD: &str = "It ships in plugins bad. Sorry. Scratch that. It's in plugins good.";

    #[test]
    fn a_lead_in_sentence_before_the_cue_belongs_to_it() {
        assert_eq!(run(HEARD), "It's in plugins good.");
        assert_eq!(
            run("One. Two. Oh, sorry. No wait. Strike that. Three."),
            "One. Three."
        );
        assert_eq!(run("I said no. Scratch that. Fine."), "Fine.");
    }

    #[test]
    fn lead_ins_with_no_cue_retract_nothing() {
        assert_eq!(run("It is red. Sorry."), "It is red. Sorry.");
        assert_eq!(run("Sorry. I meant Tuesday."), "Sorry. I meant Tuesday.");
        assert_eq!(run("It is red. Um. Fine."), "It is red. Um. Fine.");
    }

    #[test]
    fn lead_in_sentences_are_told_apart() {
        assert!(lead_in_only("Sorry."));
        assert!(lead_in_only(" Oh, sorry. "));
        assert!(lead_in_only("No wait."));
        assert!(!lead_in_only("Sorry I'm late."));
        assert!(!lead_in_only("Scratch that."));
        assert!(!lead_in_only(""));
    }

    #[test]
    fn only_a_sentence_that_opens_with_a_cue_reaches_back() {
        assert!(takes_back_previous("Sorry, scratch that."));
        assert!(takes_back_previous(" No wait, delete that"));
        assert!(takes_back_previous("Strike that. "));
        assert!(!takes_back_previous("It is red, scratch that."));
        assert!(!takes_back_previous("Scratch that itch."));
        assert!(!takes_back_previous("Scratch"));
        assert!(!takes_back_previous(""));
    }
}
