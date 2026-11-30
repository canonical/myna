//! Spoken punctuation and layout. The speech model punctuates the pause
//! around a command ("Hello, comma, how are you."), so the command's mark
//! replaces those. "literal comma" types the word, and a command named as
//! a thing ("a comma", "the trial period") stays a word.

use super::{keep_ends, tokens, Tok};

#[derive(Clone, Copy, PartialEq)]
enum Command {
    /// Attaches to the word before; `true` when it ends a sentence.
    Mark(&'static str, bool),
    Open(&'static str),
    Close(&'static str),
    Break(&'static str),
}

use Command::{Break, Close, Mark, Open};

const COMMANDS: &[(&str, Command)] = &[
    ("comma", Mark(",", false)),
    ("full stop", Mark(".", true)),
    ("period", Mark(".", true)),
    ("question mark", Mark("?", true)),
    ("exclamation mark", Mark("!", true)),
    ("exclamation point", Mark("!", true)),
    ("semicolon", Mark(";", false)),
    ("semi colon", Mark(";", false)),
    ("colon", Mark(":", false)),
    ("new paragraph", Break("\n\n")),
    ("new line", Break("\n")),
    ("newline", Break("\n")),
    ("open quote", Open("\u{201c}")),
    ("open quotes", Open("\u{201c}")),
    ("close quote", Close("\u{201d}")),
    ("close quotes", Close("\u{201d}")),
    ("end quote", Close("\u{201d}")),
    ("open bracket", Open("(")),
    ("open parenthesis", Open("(")),
    ("close bracket", Close(")")),
    ("close parenthesis", Close(")")),
];

/// Words that make the command after them a thing being talked about.
const DETERMINERS: &[&str] = &[
    "a", "an", "the", "this", "that", "another", "each", "every", "no", "any", "my", "your",
    "their", "his", "her", "its", "our", "oxford", "missing", "extra", "whole",
];

/// Words "period" follows as a noun even without a determiner next to it.
const PERIODS: &[&str] = &[
    "trial", "time", "same", "long", "short", "grace", "notice", "waiting", "cooling", "off",
    "first", "last", "next", "which",
];

/// The command at token `at`, and the tokens it takes.
fn command(toks: &[Tok<'_>], at: usize) -> Option<(Command, usize)> {
    let word = |i: usize| toks.get(i).map_or("", |t| t.key.as_str());
    let pair = format!("{} {}", word(at), word(at + 1));
    let (name, len, command) = COMMANDS.iter().find_map(|(name, command)| {
        if *name == word(at) {
            Some((*name, 1, *command))
        } else if *name == pair && toks[at].trail.is_empty() {
            Some((*name, 2, *command))
        } else {
            None
        }
    })?;
    let before = at.checked_sub(1).map_or("", &word);
    let clause_start = at.checked_sub(1).is_none_or(|i| !toks[i].trail.is_empty());
    if !clause_start && DETERMINERS.contains(&before) {
        return None;
    }
    // "a period of time" and "the trial period ends" are not full stops.
    if name == "period" {
        let ends = at + len == toks.len() || !toks[at + len - 1].trail.is_empty();
        if !ends || PERIODS.contains(&before) {
            return None;
        }
    }
    Some((command, len))
}

/// The text being built, and how its next word joins it.
#[derive(Default)]
struct Out {
    text: String,
    /// No space before the next word: after an opener or a break.
    glued: bool,
    /// Capitalise the next word: after a sentence or a break.
    capital: bool,
    /// Up to here the text ends in a mark the speaker asked for.
    spoken: usize,
}

impl Out {
    fn word(&mut self, lead: &str, word: &str, trail: &str) {
        if !self.text.is_empty() && !self.glued {
            self.text.push(' ');
        }
        self.text.push_str(lead);
        let mut chars = word.chars();
        match chars.next() {
            Some(first) if self.capital => {
                self.text.extend(first.to_uppercase());
                self.text.push_str(chars.as_str());
            }
            _ => self.text.push_str(word),
        }
        self.text.push_str(trail);
        self.glued = false;
        self.capital = false;
    }

    /// Drop the marks the speech model put where a command was said.
    fn unmark(&mut self, which: &[char]) {
        let kept = self.text.trim_end_matches(which).len();
        self.text.truncate(kept.max(self.spoken));
    }

    fn apply(&mut self, command: Command, opening: bool) {
        match command {
            Mark(mark, ends) => {
                self.unmark(&['.', ',', ';', ':', '!', '?']);
                self.text.push_str(mark);
                self.spoken = self.text.len();
                self.glued = false;
                self.capital = ends;
            }
            Close(mark) => {
                self.unmark(&[',', ';', ':']);
                self.text.push_str(mark);
                self.glued = false;
            }
            Open(mark) => {
                if !self.text.is_empty() && !self.glued {
                    self.text.push(' ');
                }
                self.text.push_str(mark);
                self.glued = true;
            }
            Break(lines) => {
                self.unmark(&[',', ';', ':']);
                self.text.push_str(lines);
                self.glued = true;
                self.capital = !opening;
            }
        }
    }
}

pub fn apply(text: &str) -> String {
    let toks = tokens(text);
    let mut out = Out::default();
    let mut changed = false;
    let mut at = 0;
    while at < toks.len() {
        let tok = &toks[at];
        if tok.key == "literal" && tok.trail.is_empty() {
            if let Some(len) = (at + 1 < toks.len())
                .then(|| {
                    let pair = toks
                        .get(at + 2)
                        .map(|n| format!("{} {}", toks[at + 1].key, n.key));
                    let single = &toks[at + 1].key;
                    COMMANDS.iter().find_map(|(name, _)| {
                        if Some(*name) == pair.as_deref() {
                            Some(2)
                        } else {
                            (name == single).then_some(1)
                        }
                    })
                })
                .flatten()
            {
                for said in &toks[at + 1..at + 1 + len] {
                    out.word(said.lead, said.word, said.trail);
                }
                at += 1 + len;
                changed = true;
                continue;
            }
        }
        match command(&toks, at) {
            Some((command, len)) => {
                let last = &toks[at + len - 1];
                out.apply(command, out.text.is_empty());
                // The model's mark after a bracket or quote still belongs
                // to the sentence.
                if matches!(command, Close(_)) {
                    out.text.push_str(last.trail);
                }
                at += len;
                changed = true;
            }
            None => {
                out.word(tok.lead, tok.word, tok.trail);
                at += 1;
            }
        }
    }
    if !changed {
        return text.to_owned();
    }
    // A break at either end is the point of the piece: keep it.
    let leading = text.len() - text.trim_start().len();
    if out.text.starts_with('\n') || out.text.ends_with('\n') {
        return format!("{}{}", &text[..leading], out.text);
    }
    keep_ends(text, &out.text)
}

#[cfg(test)]
mod tests {
    use super::apply;

    #[test]
    fn a_spoken_mark_replaces_the_ones_the_model_put_around_it() {
        for (said, typed) in [
            (
                "Hello comma how are you question mark",
                "Hello, how are you?",
            ),
            ("Hello, comma, how are you.", "Hello, how are you."),
            ("How are you, question mark.", "How are you?"),
            ("That is all full stop thank you", "That is all. Thank you"),
            ("I am done, period.", "I am done."),
            ("Dear Sam comma new line thanks", "Dear Sam,\nThanks"),
            (
                "First part. New paragraph. second part",
                "First part.\n\nSecond part",
            ),
            ("New paragraph.", "\n\n"),
            (
                "He said open quote hi close quote.",
                "He said \u{201c}hi\u{201d}.",
            ),
            (
                "Call me open bracket later close bracket",
                "Call me (later)",
            ),
            ("Type literal comma here", "Type comma here"),
            ("Wow exclamation mark", "Wow!"),
        ] {
            assert_eq!(apply(said), typed, "{said}");
        }
    }

    #[test]
    fn a_command_talked_about_stays_a_word() {
        for said in [
            "Add a comma after that.",
            "The trial period ends today.",
            "It was a long period of time.",
            "We start a new line of products.",
            "The colon is part of the gut.",
            "That period was hard.",
            "Nothing to do here.",
        ] {
            assert_eq!(apply(said), said);
        }
    }
}
