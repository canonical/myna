//! A spoken retraction: "scratch that" takes back the clause before it.
//!
//! One definition for the step that applies it (`myna-text`) and for the
//! check that lets an edit drop what it retracts, however long: both read
//! the same tokens the same way. The words are data, one
//! `data/retraction/<tag>.conf` per language, built in because the daemon
//! and the text provider are confined apart. A cue is matched whatever the
//! language setting, with the lead-ins of its own file: a cue phrase of one
//! language is no words in another's. Only `status = reviewed` files, read
//! by a speaker, are applied: a wrong cue deletes speech, so a draft stays
//! out until then. Languages written without spaces have none yet: the rule
//! reads words.

use std::sync::LazyLock;

const FILES: &[(&str, &str)] = &[
    ("ar", include_str!("../data/retraction/ar.conf")),
    ("bn", include_str!("../data/retraction/bn.conf")),
    ("en", include_str!("../data/retraction/en.conf")),
    ("es", include_str!("../data/retraction/es.conf")),
    ("fr", include_str!("../data/retraction/fr.conf")),
    ("hi", include_str!("../data/retraction/hi.conf")),
    ("pt", include_str!("../data/retraction/pt.conf")),
    ("ru", include_str!("../data/retraction/ru.conf")),
    ("ur", include_str!("../data/retraction/ur.conf")),
];

const MARKS: &[char] = &[
    '.', ',', ';', ':', '!', '?', '\u{2026}', // and the other scripts' own:
    '\u{0964}', '\u{0965}', '\u{06d4}', '\u{061f}', '\u{060c}', '\u{061b}',
];
/// The marks that end a sentence, besides the full stop.
const ENDS: &[char] = &[
    '!', '?', '\u{2026}', '\u{0964}', '\u{0965}', '\u{06d4}', '\u{061f}',
];
/// The marks that end a clause inside a sentence.
const CLAUSE_MARKS: &[char] = &[',', ';', ':', '\u{060c}', '\u{061b}'];
const CLOSERS: &[char] = &['"', '\'', ')', ']', '\u{201d}', '\u{2019}', '\u{bb}'];

/// One language's words, folded as `bare` reads them.
#[derive(Default)]
struct Table {
    cues: Vec<Vec<String>>,
    lead_ins: Vec<String>,
    /// Lead-ins only with a mark after them, written `não,` in the file:
    /// "não, apaga isso" takes back, "não apaga isso" says not to delete.
    marked_lead_ins: Vec<String>,
    abbreviations: Vec<String>,
    /// Words that stand in for one another ("monday tuesday ..."), one
    /// class a line: "Monday. Scratch that. Tuesday." swaps one word.
    swaps: Vec<Vec<String>>,
}

impl Table {
    fn parse(file: &str) -> Self {
        let mut table = Table::default();
        let mut section = "";
        for line in file.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                Some(name) => section = name,
                None if section == "cues" => {
                    table.cues.push(line.split_whitespace().map(bare).collect());
                }
                None if section == "lead-ins" && marked(line) => {
                    table.marked_lead_ins.push(bare(line));
                }
                None if section == "lead-ins" => table.lead_ins.push(bare(line)),
                None if section == "abbreviations" => table.abbreviations.push(line.to_owned()),
                None if section == "swaps" => {
                    table
                        .swaps
                        .push(line.split_whitespace().map(bare).collect());
                }
                None => {}
            }
        }
        table
    }

    fn is_lead_in(&self, token: &str) -> bool {
        let word = bare(token);
        self.lead_ins.contains(&word) || (marked(token) && self.marked_lead_ins.contains(&word))
    }

    /// Whether `said` and `instead` are two words of one swap class.
    fn swaps(&self, said: &str, instead: &str) -> bool {
        let (said, instead) = (bare(said), bare(instead));
        said != instead
            && self
                .swaps
                .iter()
                .any(|class| class.contains(&said) && class.contains(&instead))
    }

    /// How many of `tokens`, from the first, are one of the cues: the last
    /// word ends a clause, by its mark or by ending the text.
    fn cue(&self, tokens: &[&str]) -> Option<usize> {
        self.cues.iter().find_map(|cue| {
            let said = tokens.get(..cue.len())?;
            let ends = said.last().is_some_and(|t| marked(t)) || cue.len() == tokens.len();
            (ends && said.iter().zip(cue).all(|(t, w)| bare(t) == *w)).then_some(cue.len())
        })
    }
}

static TABLES: LazyLock<Vec<Table>> = LazyLock::new(|| {
    FILES
        .iter()
        .filter(|(_, file)| file.lines().any(|line| line == "status = reviewed"))
        .map(|(_, file)| Table::parse(file))
        .collect()
});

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

/// Whether `token` ends a clause: a sentence, or at a comma, semicolon or
/// colon.
fn ends_clause(tables: &[Table], token: &str) -> bool {
    let token = token.trim_end_matches(CLOSERS);
    token.ends_with(CLAUSE_MARKS) || ends_sentence(tables, token)
}

fn ends_sentence(tables: &[Table], token: &str) -> bool {
    let token = token.trim_end_matches(CLOSERS);
    token.ends_with(ENDS)
        || (token.ends_with('.') && {
            let word = bare(token);
            !tables.iter().any(|t| t.abbreviations.contains(&word))
        })
}

/// Which of `tokens` (whitespace-separated words) survive their retractions.
///
/// A cue is "scratch that" or another of the tables' phrases that starts a
/// clause (the text begins, or the word before ends in a mark, once the
/// lead-ins "sorry" or "no wait" are set aside) and ends one (a mark on
/// its last word, or the end of the text); "scratch that itch" is no cue. It
/// takes back the words said since the last clause boundary (a comma,
/// semicolon, colon or sentence end), or, when there are none, the clause
/// before it, or everything said when none ended.
pub fn keep(tokens: &[&str]) -> Vec<bool> {
    keep_in(&TABLES, tokens)
}

fn keep_in(tables: &[Table], tokens: &[&str]) -> Vec<bool> {
    let mut kept: Vec<usize> = Vec::with_capacity(tokens.len());
    let mut at = 0;
    while at < tokens.len() {
        let rest = tokens.get(at..).unwrap_or_default();
        let retraction = tables.iter().find_map(|table| {
            let length = table.cue(rest)?;
            let (from, start) = retracted_from(tables, table, tokens, &kept)?;
            // "Meet me on Monday. Scratch that. Tuesday.": one word said
            // instead of one of its kind takes back that word alone.
            let instead = tokens
                .get(at + length)
                .filter(|new| tokens.len() == at + length + 1 || ends_sentence(tables, new));
            let last = start
                .checked_sub(1)
                .and_then(|k| kept.get(k))
                .and_then(|&i| tokens.get(i));
            let swapped = instead
                .zip(last)
                .is_some_and(|(new, old)| table.swaps(old, new));
            Some((length, if swapped { start - 1 } else { from }))
        });
        if let Some((length, from)) = retraction {
            kept.truncate(from);
            at += length;
        } else {
            kept.push(at);
            at += 1;
        }
    }
    let mut mask = vec![false; tokens.len()];
    for i in kept {
        if let Some(slot) = mask.get_mut(i) {
            *slot = true;
        }
    }
    mask
}

/// How many of the `kept` words survive a cue of `table` said after them
/// and where the words it takes back end (past its lead-ins), none when the
/// words before it do not leave it opening a clause.
fn retracted_from(
    tables: &[Table],
    table: &Table,
    tokens: &[&str],
    kept: &[usize],
) -> Option<(usize, usize)> {
    let word = |k: usize| kept.get(k).and_then(|&i| tokens.get(i).copied());
    let sentence_start = |end: usize| {
        (0..end)
            .rev()
            .find(|&k| word(k).is_some_and(|t| ends_sentence(tables, t)))
            .map_or(0, |k| k + 1)
    };
    let clause_start = |end: usize| {
        (0..end)
            .rev()
            .find(|&k| word(k).is_some_and(|t| ends_clause(tables, t)))
            .map_or(0, |k| k + 1)
    };
    let mut start = kept.len();
    while start > 0
        && word(start - 1).is_some_and(|t| table.is_lead_in(t) && !ends_sentence(tables, t))
    {
        start -= 1;
    }
    // A sentence of lead-ins alone ("Sorry.") belongs to the cue after it.
    while start > 0 && word(start - 1).is_some_and(|t| ends_sentence(tables, t)) {
        let from = sentence_start(start - 1);
        if !(from..start).all(|k| word(k).is_some_and(|t| table.is_lead_in(t))) {
            break;
        }
        start = from;
    }
    // A lead-in right before the cue ("bad sorry scratch that,") opens the
    // clause when the speech model wrote no mark there.
    // A word that negates unless a mark follows it ("não") is no lead-in here.
    let led_in = start < kept.len()
        && !word(start.wrapping_sub(1)).is_some_and(|t| table.marked_lead_ins.contains(&bare(t)));
    if start > 0 && !led_in && !word(start - 1).is_some_and(marked) {
        return None;
    }
    let from = clause_start(start);
    let from = if from == start {
        clause_start(from.saturating_sub(1))
    } else {
        from
    };
    Some((from, start))
}

/// Whether `sentence` opens with a cue, past its lead-ins, so the cue
/// takes back the clause before it rather than words of its own.
pub fn takes_back_previous(sentence: &str) -> bool {
    let tokens: Vec<&str> = sentence.split_whitespace().collect();
    TABLES.iter().any(|table| {
        let lead = tokens
            .iter()
            .take_while(|t| table.is_lead_in(t) && !ends_sentence(&TABLES, t))
            .count();
        tokens
            .get(lead..)
            .is_some_and(|rest| table.cue(rest).is_some())
    })
}

/// Whether `sentence` is nothing but lead-ins ("Sorry.", "Oh, sorry."),
/// which a cue after it may still claim.
pub fn lead_in_only(sentence: &str) -> bool {
    let tokens: Vec<&str> = sentence.split_whitespace().collect();
    !tokens.is_empty()
        && TABLES
            .iter()
            .any(|table| tokens.iter().all(|t| table.is_lead_in(t)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> String {
        run_in(&TABLES, text)
    }

    /// Every file, drafts included: what a draft will do once reviewed.
    fn run_all(text: &str) -> String {
        let all: Vec<Table> = FILES.iter().map(|(_, f)| Table::parse(f)).collect();
        run_in(&all, text)
    }

    fn run_in(tables: &[Table], text: &str) -> String {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let mask = keep_in(tables, &tokens);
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
    fn a_lead_in_written_with_a_mark_counts_only_with_one() {
        let table = [Table::parse("[cues]\napaga isso\n[lead-ins]\nnão,\n")];
        assert_eq!(run_in(&table, "Um. Dois. Não, apaga isso."), "Um.");
        assert_eq!(run_in(&table, "Um. Dois. Não. Apaga isso."), "Um.");
        let asked = "Um. Dois. Não apaga isso.";
        assert_eq!(run_in(&table, asked), asked);
    }

    #[test]
    fn a_boundary_inside_the_sentence_is_honoured() {
        for (heard, kept) in [
            (
                "We ship Friday, the fix is in bad, scratch that, it is in good.",
                "We ship Friday, it is in good.",
            ),
            (
                "We ship Friday; the fix is in bad, sorry, scratch that, it is in good.",
                "We ship Friday; it is in good.",
            ),
            ("Note: it is red, strike that. Blue.", "Note: Blue."),
            ("It is red, scratch that, blue.", "blue."),
        ] {
            assert_eq!(run(heard), kept, "{heard}");
        }
    }

    #[test]
    fn one_word_said_instead_of_one_of_its_kind_takes_back_that_word() {
        for (heard, kept) in [
            (
                "Meet me on Monday. Scratch that. Tuesday.",
                "Meet me on Tuesday.",
            ),
            (
                "Meet me on Monday. Sorry, scratch that, Tuesday.",
                "Meet me on Tuesday.",
            ),
            (
                "Fine. See you in May. Strike that. June.",
                "Fine. See you in June.",
            ),
            // Not of one kind, or more said than the word: the sentence goes.
            ("Meet me on Monday. Scratch that. Fine.", "Fine."),
            (
                "Meet me on Monday. Scratch that. Tuesday works.",
                "Tuesday works.",
            ),
            ("Meet me on Monday. Scratch that. May.", "May."),
        ] {
            assert_eq!(run(heard), kept, "{heard}");
        }
    }

    #[test]
    fn a_lead_in_before_the_cue_opens_it_when_no_mark_stands_there() {
        assert_eq!(
            run("It ships in plugins bad sorry scratch that, it ships in plugins good."),
            "it ships in plugins good."
        );
        assert_eq!(run("It is red no wait scratch that. Blue."), "Blue.");
        for text in [
            "It is red scratch that, it is blue.",
            "I like red scratch that I like blue",
        ] {
            assert_eq!(run(text), text);
        }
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
    fn every_table_says_what_its_examples_do() {
        for (tag, file) in FILES {
            let table = Table::parse(file);
            let status = file.lines().find_map(|l| l.strip_prefix("status = "));
            assert!(matches!(status, Some("draft" | "reviewed")), "{tag}");
            let examples: Vec<(&str, &str)> = file
                .split_once("\n[examples]\n")
                .map(|(_, e)| e.lines().filter_map(|l| l.split_once(" = ")).collect())
                .unwrap_or_default();
            for (heard, kept) in &examples {
                assert_eq!(&run_all(heard), kept, "{tag}: {heard}");
            }
            assert!(!table.cues.is_empty(), "{tag}");
            for cue in &table.cues {
                let says = |heard: &str| {
                    let words: Vec<String> = heard.split_whitespace().map(bare).collect();
                    words.windows(cue.len()).any(|w| w == cue.as_slice())
                };
                assert!(
                    examples.iter().any(|(h, k)| says(h) && h != k),
                    "{tag}: no example retracts with {cue:?}"
                );
                assert!(
                    examples.iter().any(|(h, k)| says(h) && h == k),
                    "{tag}: no literal use of {cue:?}"
                );
            }
        }
    }

    #[test]
    fn a_draft_language_is_typed_as_said_until_a_speaker_reviews_it() {
        let spanish = "Es rojo. Perdón, borra eso. Es azul.";
        let french = "Il est rouge. Pardon, efface ça. Il est bleu.";
        assert_eq!(run(spanish), spanish);
        assert_eq!(run(french), french);
        assert!(!takes_back_previous("Non, attendez, rayez ça."));
        assert_eq!(run_all(spanish), "Es azul.");
        assert_eq!(run_all(french), "Il est bleu.");
    }

    #[test]
    fn with_no_mark_before_it_a_cue_is_typed_as_said() {
        // A speech model that punctuates nothing mid-dictation: "I had to
        // scratch that" and a command read the same, and a wrong deletion
        // loses what was said.
        for text in [
            "I like red scratch that I like blue",
            "it is red scratch that",
        ] {
            assert_eq!(run(text), text);
        }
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

    #[test]
    fn the_public_mask_marks_what_survives() {
        let tokens = ["One.", "Two.", "Scratch", "that.", "Three."];
        assert_eq!(keep(&tokens), [true, false, false, false, true]);
        assert_eq!(keep(&["Plain", "words"]), [true, true]);
    }

    #[test]
    fn only_the_abbreviations_section_lists_abbreviations() {
        let table = Table::parse("[abbreviations]\netc.\n[other]\nnot-one.\n");
        assert_eq!(table.abbreviations, ["etc."]);
    }

    #[test]
    fn a_word_is_read_without_its_marks_brackets_and_quotes() {
        assert_eq!(bare("(Word)"), "word");
        assert_eq!(bare("[word],"), "word");
        assert_eq!(bare("\u{201c}Word\u{201d}"), "word");
    }
}
