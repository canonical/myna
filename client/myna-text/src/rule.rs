//! Stutters, filled pauses and retractions, removed without a model.
//!
//! Only what no speaker means is touched: an immediate repeat of one to
//! four words, a vocalised pause (`um`, `euh`, `ähm`) and, in English, the
//! sentence a "scratch that" takes back. Words that are
//! sometimes a pause and sometimes speech (`like`, `so`, `well`) and
//! self-repairs are left for the tagger, which runs on what this leaves.

/// Whose pauses to strip. `Any` holds only those that are no word in any
/// supported language, for text whose language is not known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lang {
    Any,
    En,
}

impl Lang {
    /// English for `en`; for any other language only the pauses that are
    /// no word in any of them.
    pub(crate) fn of(language: Option<&str>) -> Self {
        match language {
            Some("en") => Lang::En,
            _ => Lang::Any,
        }
    }

    fn is_pause(self, word: &str) -> bool {
        let word = word.to_lowercase();
        match self {
            Lang::Any => matches!(
                word.as_str(),
                "um" | "uh" | "uhm" | "erm" | "euh" | "äh" | "ähm"
            ),
            Lang::En => matches!(word.as_str(), "um" | "uh" | "uhm" | "erm" | "hmm"),
        }
    }
}

/// Words said twice on purpose, and negations, whose doubling is not ours
/// to undo. Anything else said twice in a row is a stutter, except a name
/// (capitalised both times, which a speech model never does for a stutter),
/// a run of three or more content words (a chant) and content words set off
/// by a comma ("a long, long way").
const REDUPLICATION: &[&str] = &[
    "very", "so", "really", "had", "that", "bye", "no", "way", "night", "knock", "la", "ha", "now",
    "there", "well", "yes", "not", "never", "nor",
];

/// Spoken digits and numbers: said twice they are a year or a code
/// ("twenty twenty six", "five five one two"), and a stutter left in does
/// less harm than a digit dropped.
const NUMBERS: &[&str] = &[
    "zero",
    "oh",
    "nought",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
    "twenty",
    "thirty",
    "forty",
    "fifty",
    "sixty",
    "seventy",
    "eighty",
    "ninety",
    "hundred",
    "thousand",
    "million",
];

fn number(word: &str) -> bool {
    NUMBERS.contains(&word.to_lowercase().as_str())
        || (!word.is_empty() && word.chars().all(|c| c.is_ascii_digit()))
}

/// Words that start a clause, which a stuttered opening "so" leads into.
const CLAUSE_STARTS: &[&str] = &["yeah", "i", "we", "you", "he", "she", "they", "it", "the"];

/// Words that name what a doubled digit after them labels ("gate two two").
const LABELS: &[&str] = &[
    "room", "gate", "flight", "line", "platform", "number", "code",
];

/// Whether the doubled word at `at` is a stutter by its place in the
/// sentence, for the words the list and the numbers otherwise protect: a
/// "so" that opens a sentence before a clause, and one to nine said twice
/// to count something ("two two or so things", "three three options").
fn stutter_in_context(toks: &[Tok], at: usize) -> bool {
    let word = |i: usize| toks.get(i).map(|t| t.word.to_lowercase());
    let next = word(at + 2).unwrap_or_default();
    match word(at).unwrap_or_default().as_str() {
        "so" => {
            let mut start = at;
            while start > 0
                && toks
                    .get(start - 1)
                    .is_some_and(|t| Lang::Any.is_pause(&t.word))
            {
                start -= 1;
            }
            (start == 0 || toks.get(start - 1).is_some_and(Tok::closes_sentence))
                && CLAUSE_STARTS.contains(&next.as_str())
        }
        "one" | "two" | "three" | "four" | "five" | "six" | "seven" | "eight" | "nine" => {
            let plural = next.len() > 3
                && next.ends_with('s')
                && !["ss", "us", "is"].iter().any(|e| next.ends_with(e));
            let or_so = next == "or" && word(at + 3).as_deref() == Some("so");
            toks.get(at + 1).is_some_and(|t| t.trail.is_empty())
                && (plural || or_so)
                && (at == 0
                    || !(toks.get(at - 1).is_some_and(|t| number(&t.word))
                        || word(at - 1).is_some_and(|w| LABELS.contains(&w.as_str()))))
        }
        _ => false,
    }
}

const FUNCTION_WORDS: &[&str] = &[
    "i", "we", "you", "he", "she", "it", "they", "the", "a", "an", "and", "but", "or", "to", "of",
    "in", "on", "at", "for", "with", "is", "are", "was", "my", "your", "our", "if",
];

/// Whether `word` (any case) is a function word, which a repeat says by habit.
pub(crate) fn is_function_word(word: &str) -> bool {
    FUNCTION_WORDS.contains(&word.to_lowercase().as_str())
}

const STOPS: &[char] = &['.', '!', '?', ';', ':', '\u{2026}'];
const MARKS: &[char] = &['.', ',', ';', ':', '!', '?', '\u{2026}'];
const OPENERS: &[char] = &['"', '\'', '(', '[', '\u{201c}', '\u{2018}'];
const CLOSERS: &[char] = &['"', '\'', ')', ']', '\u{201d}', '\u{2019}'];

/// A whitespace-delimited token split into the word and what surrounds it.
#[derive(Clone)]
struct Tok {
    lead: String,
    word: String,
    trail: String,
}

impl Tok {
    fn new(raw: &str) -> Self {
        let body = raw.trim_start_matches(OPENERS);
        let lead = raw.get(..raw.len() - body.len()).unwrap_or_default();
        let word_end = body
            .trim_end_matches(|c| MARKS.contains(&c) || CLOSERS.contains(&c))
            .len();
        let (word, trail) = body.split_at_checked(word_end).unwrap_or((body, ""));
        Tok {
            lead: lead.to_owned(),
            word: word.to_owned(),
            trail: trail.to_owned(),
        }
    }

    fn closes_sentence(&self) -> bool {
        self.trail.contains(STOPS)
    }

    fn render(&self) -> String {
        format!("{}{}{}", self.lead, self.word, self.trail)
    }
}

fn name(word: &str) -> bool {
    word != "I" && word.chars().next().is_some_and(char::is_uppercase)
}

/// Whether the `k` tokens at `at` and the `k` after spell one stutter.
fn stutter(toks: &[Tok], at: usize, k: usize) -> bool {
    let Some((a, b)) = toks.get(at..at + k).zip(toks.get(at + k..at + 2 * k)) else {
        return false;
    };
    let same = a
        .iter()
        .zip(b)
        .all(|(x, y)| !x.word.is_empty() && x.word.to_lowercase() == y.word.to_lowercase());
    if !same || a.iter().any(Tok::closes_sentence) || b.iter().all(|t| name(&t.word)) {
        return false;
    }
    if k == 1 && stutter_in_context(toks, at) {
        return true;
    }
    let paused = a.last().is_some_and(|t| t.trail.contains(','));
    if paused
        && !a
            .iter()
            .all(|t| FUNCTION_WORDS.contains(&t.word.to_lowercase().as_str()))
    {
        return false;
    }
    if a.iter().all(|t| number(&t.word)) {
        return false;
    }
    if k > 1 {
        return true;
    }
    let Some(first) = a.first() else {
        return false;
    };
    let w = first.word.to_lowercase();
    if REDUPLICATION.contains(&w.as_str()) || w.ends_with("n't") || w.ends_with("n\u{2019}t") {
        return false;
    }
    let same = |t: &&Tok| t.word.to_lowercase() == w;
    let run = toks
        .get(..at)
        .unwrap_or_default()
        .iter()
        .rev()
        .take_while(same)
        .count()
        + toks
            .get(at..)
            .unwrap_or_default()
            .iter()
            .take_while(same)
            .count();
    run < 3 || FUNCTION_WORDS.contains(&w.as_str())
}

/// Drops the second copy of every immediate repeat, longest phrase first so
/// that "in the in the" is one repeat of two words. The first copy keeps its
/// casing and opening mark and takes the second copy's closing mark.
fn collapse(toks: &mut Vec<Tok>) -> bool {
    let mut edited = false;
    for k in (1..=4).rev() {
        let mut at = 0;
        while at + 2 * k <= toks.len() {
            if stutter(toks, at, k) {
                let trail = toks
                    .get(at + 2 * k - 1)
                    .map(|t| t.trail.clone())
                    .unwrap_or_default();
                if let Some(first) = toks.get_mut(at + k - 1) {
                    first.trail = trail;
                }
                toks.drain(at + k..at + 2 * k);
                edited = true;
            } else {
                at += 1;
            }
        }
    }
    edited
}

/// Drops each pause with the commas around it. A sentence mark on the pause
/// ("tomorrow, um.") ends the word before it, and a sentence that lost its
/// first word capitalises the next.
fn unpause(toks: Vec<Tok>, lang: Lang) -> (Vec<Tok>, bool) {
    let mut out: Vec<Tok> = Vec::with_capacity(toks.len());
    let (mut edited, mut capital) = (false, false);
    for tok in toks {
        if !(tok.lead.is_empty() && lang.is_pause(&tok.word)) {
            if capital && !tok.word.chars().any(char::is_uppercase) {
                let mut chars = tok.word.chars();
                let first: String = chars
                    .next()
                    .into_iter()
                    .flat_map(char::to_uppercase)
                    .collect();
                out.push(Tok {
                    word: first + chars.as_str(),
                    ..tok
                });
            } else {
                out.push(tok);
            }
            capital = false;
            continue;
        }
        edited = true;
        if let Some(prev) = out.last_mut() {
            if tok.closes_sentence() {
                prev.trail.clone_from(&tok.trail);
            } else if tok.trail.contains(',') && prev.trail == "," {
                prev.trail.clear();
            }
        }
        capital = capital || out.last().is_none_or(Tok::closes_sentence);
    }
    (out, edited)
}

/// Drops what the speaker took back (`myna_core::retraction`), and gives a
/// capital to the word that now opens the text or a sentence.
fn retract(toks: Vec<Tok>, text: &str) -> (Vec<Tok>, bool) {
    let raw: Vec<&str> = text.split_whitespace().collect();
    let keep = myna_core::retraction::keep(&raw);
    if keep.iter().all(|&k| k) {
        return (toks, false);
    }
    let mut out: Vec<Tok> = Vec::with_capacity(toks.len());
    let mut after_gap = false;
    for (tok, keep) in toks.into_iter().zip(keep) {
        if !keep {
            after_gap = true;
            continue;
        }
        let opens = out.last().is_none_or(Tok::closes_sentence);
        let word = match tok.word.chars().next() {
            Some(first) if after_gap && opens && first.is_lowercase() => {
                let upper: String = first.to_uppercase().collect();
                format!(
                    "{upper}{}",
                    tok.word.get(first.len_utf8()..).unwrap_or_default()
                )
            }
            _ => tok.word.clone(),
        };
        out.push(Tok { word, ..tok });
        after_gap = false;
    }
    (out, true)
}

pub(crate) fn clean(text: &str, lang: Lang) -> String {
    let mut toks: Vec<Tok> = text.split_whitespace().map(Tok::new).collect();
    let mut retracted = false;
    if lang == Lang::En {
        (toks, retracted) = retract(toks, text);
    }
    let collapsed = collapse(&mut toks);
    let (toks, paused) = unpause(toks, lang);
    if !(collapsed || paused || retracted) {
        return text.to_owned();
    }
    if toks.is_empty() {
        return String::new();
    }
    let lead = text
        .get(..text.len() - text.trim_start().len())
        .unwrap_or_default();
    let tail = text.get(text.trim_end().len()..).unwrap_or_default();
    let words: Vec<String> = toks.iter().map(Tok::render).collect();
    format!("{lead}{}{tail}", words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn en(text: &str) -> String {
        clean(text, Lang::En)
    }

    #[test]
    fn a_retraction_takes_back_the_sentence_before_it() {
        assert_eq!(
            en("It ships in plugins bad. Sorry, scratch that. It's in plugins good."),
            "It's in plugins good."
        );
        assert_eq!(
            en("Hello there. It is red. Scratch that, it is blue."),
            "Hello there. It is blue."
        );
        assert_eq!(
            en("We ship Friday, the fix is in bad, scratch that, it is in good."),
            "We ship Friday, it is in good."
        );
        assert_eq!(en("Hello there. Scratch that."), "");
        assert_eq!(
            en("Meet me on Monday. Scratch that. Tuesday."),
            "Meet me on Tuesday."
        );
        assert_eq!(
            en(
                "The fix ships in the Gstreamer plugins bad sorry scratch that, it ships in the Gstreamer plugins good package."
            ),
            "It ships in the Gstreamer plugins good package."
        );
        assert_eq!(
            en("Scratch that itch is hard."),
            "Scratch that itch is hard."
        );
        assert_eq!(
            clean("Hi. Scratch that. hello", Lang::Any),
            "Hi. Scratch that. hello"
        );
    }

    #[test]
    fn a_stutter_keeps_one_copy_and_the_first_ones_case() {
        assert_eq!(en("I I think so."), "I think so.");
        assert_eq!(
            en("We meet in the in the morning."),
            "We meet in the morning."
        );
        assert_eq!(en("I, I think so."), "I think so.");
        assert_eq!(en("Say echo echo now."), "Say echo now.");
        assert_eq!(
            en("We need the report the report today."),
            "We need the report today."
        );
        assert_eq!(en("Send the report report."), "Send the report.");
    }

    #[test]
    fn a_repeat_made_on_purpose_stays() {
        for kept in [
            "It was very very cold.",
            "That is a very, very good idea.",
            "She said bye bye and left.",
            "We had had enough.",
            "I know that that is true.",
            "A fifty fifty chance.",
            "Stop. Stop. Go.",
            "Knock knock, who is there?",
        ] {
            assert_eq!(en(kept), kept);
        }
    }

    #[test]
    fn a_repeat_after_a_comma_is_said_on_purpose_unless_it_is_function_words() {
        for kept in [
            "It is a long, long way to go.",
            "Come on, come on, we're late.",
            "Thank you, thank you so much.",
        ] {
            assert_eq!(en(kept), kept);
        }
        assert_eq!(
            en("We meet in the, in the morning."),
            "We meet in the morning."
        );
    }

    #[test]
    fn a_repeated_number_is_a_year_or_a_code_not_a_stutter() {
        for kept in [
            "The year is twenty twenty six.",
            "We met in nineteen nineteen.",
            "My code is five five one two.",
            "Room one one four, please.",
            "Dial oh oh seven.",
            "It is twenty five twenty five.",
            "Press 4 4 now.",
        ] {
            assert_eq!(en(kept), kept);
        }
        // A number among other words is still part of a repeated phrase.
        assert_eq!(en("We need two cups two cups."), "We need two cups.");
    }

    #[test]
    fn a_doubled_so_opening_a_clause_is_a_stutter() {
        assert_eq!(
            en("So so yeah, that looks good. Uh"),
            "So yeah, that looks good."
        );
        assert_eq!(
            en("So, so I think we should go."),
            "So I think we should go."
        );
        assert_eq!(
            en("Fine. So so the plan works."),
            "Fine. So the plan works."
        );
        assert_eq!(
            en("Um so so yeah, that looks good."),
            "So yeah, that looks good."
        );
        assert_eq!(en("Fine. Uh, so so we go."), "Fine. So we go.");
    }

    #[test]
    fn a_doubled_so_before_anything_else_stays() {
        for kept in [
            "It is so so good.",
            "So so many people came.",
            "The food was so so.",
            "So so.",
            "Well, so so yeah.",
        ] {
            assert_eq!(en(kept), kept);
        }
    }

    #[test]
    fn a_doubled_count_before_or_so_or_a_plural_is_a_stutter() {
        assert_eq!(
            en("Um I have like two two or so things, right?"),
            "I have like two or so things, right?"
        );
        assert_eq!(
            en("We have three three options here."),
            "We have three options here."
        );
        assert_eq!(en("I need two two tickets."), "I need two tickets.");
    }

    #[test]
    fn a_doubled_count_that_may_be_a_label_stays() {
        for kept in [
            "Room two two, please.",
            "Press four four now.",
            "Take two two.",
            "Take two two or three.",
            "Dial five five one two.",
            "It is twenty twenty six.",
            "Twenty twenty elections.",
            "Gate two two plus one.",
            "Gate two two closes at nine.",
            "Room two two opens early.",
            "Flight two two leaves at noon.",
            "Room two two doors.",
        ] {
            assert_eq!(en(kept), kept);
        }
    }

    #[test]
    fn a_pause_goes_with_its_commas() {
        assert_eq!(en("Um, we should go."), "We should go.");
        assert_eq!(en("We, uh, met."), "We met.");
        assert_eq!(en("I'll call her tomorrow, um."), "I'll call her tomorrow.");
        assert_eq!(en("Fine. Uh, next."), "Fine. Next.");
        assert_eq!(en("It was, hmm, odd."), "It was odd.");
        assert_eq!(
            en("Um, iPhone is on."),
            "IPhone is on.".replace("IPhone", "iPhone")
        );
    }

    #[test]
    fn another_language_loses_only_the_pauses_that_are_no_word_in_any() {
        let fr = Lang::of(Some("fr"));
        assert_eq!(clean("Euh, on y va.", fr), "On y va.");
        assert_eq!(clean("Hmm, on y va.", fr), "Hmm, on y va.");
        assert_eq!(clean("Hmm, we go.", Lang::of(Some("en"))), "We go.");
    }
}
