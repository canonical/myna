//! English formatting rules: numbers as digits, email and web addresses,
//! and emoji. Each reads what a speech model wrote, with
//! its capitals and punctuation, and changes only what it is sure was meant:
//! a missed conversion is typed as said, a wrong one corrupts the text.
//!
//! A rule sees one piece of a dictation at a time, so a phrase split across
//! two pieces is typed as said.

use std::path::Path;
use std::time::Instant;

use myna_graphs::text_wire::Capability;

use crate::models::Manifest;
use crate::provider::{Model, Output, Params, Refused};

mod address;
mod emoji;
mod number;

pub(crate) type Rule = fn(&str) -> String;

struct Rules {
    capability: Capability,
    rule: Rule,
}

/// The model of a `format` manifest, whose `rule` names which one.
pub(crate) fn build(_: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
    let rule = by_name(manifest.get("rule")?).ok_or("unknown rule")?;
    Ok(Box::new(Rules {
        capability: manifest.capability,
        rule,
    }))
}

pub(crate) fn by_name(name: &str) -> Option<Rule> {
    match name {
        "numbers" => Some(number::apply),
        "addresses" => Some(address::apply),
        "emoji" => Some(emoji::apply),
        _ => None,
    }
}

impl Model for Rules {
    fn capability(&self) -> Capability {
        self.capability.clone()
    }

    fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
        Ok(())
    }

    fn run(&mut self, text: &str, _: &Params, _: Instant) -> Result<Output, Refused> {
        Ok(Output::text((self.rule)(text)))
    }
}

const MARKS: &[char] = &['.', ',', ';', ':', '!', '?', '\u{2026}'];
const OPENERS: &[char] = &['"', '\'', '(', '[', '\u{201c}', '\u{2018}'];
const CLOSERS: &[char] = &['"', '\'', ')', ']', '\u{201d}', '\u{2019}'];

/// A whitespace-delimited word and the marks around it.
#[derive(Clone, Debug)]
struct Tok<'a> {
    /// The whitespace before it, as written.
    gap: &'a str,
    lead: &'a str,
    word: &'a str,
    trail: &'a str,
    /// The word lowercased, for looking up.
    key: String,
}

fn tokens(text: &str) -> Vec<Tok<'_>> {
    let mut gap_from = 0;
    text.split_whitespace()
        .map(|raw| {
            let start = raw.as_ptr().addr() - text.as_ptr().addr();
            let gap = text.get(gap_from..start).unwrap_or_default();
            gap_from = start + raw.len();
            let body = raw.trim_start_matches(OPENERS);
            let lead = raw.get(..raw.len() - body.len()).unwrap_or_default();
            let end = body
                .trim_end_matches(|c| MARKS.contains(&c) || CLOSERS.contains(&c))
                .len();
            // "p.m." keeps its last full stop as part of the word.
            let dotted = body.get(..end).is_some_and(|s| s.contains('.'))
                && body.get(end..).is_some_and(|s| s.starts_with('.'));
            let end = if dotted && end <= 3 { end + 1 } else { end };
            let (word, trail) = body.split_at_checked(end).unwrap_or((body, ""));
            Tok {
                gap,
                lead,
                word,
                trail,
                key: word.to_lowercase(),
            }
        })
        .collect()
}

/// A run of tokens replaced by one word.
struct Change {
    from: usize,
    len: usize,
    word: String,
}

/// Whether a line break or tab, which another step made, lies between
/// the tokens of the run `from..from + len`.
fn spans_structure(toks: &[Tok<'_>], from: usize, len: usize) -> bool {
    toks.get(from + 1..from + len)
        .unwrap_or_default()
        .iter()
        .any(|t| t.gap.contains(['\n', '\r', '\t']))
}

/// `text` with each change applied, keeping the marks around the run it
/// replaces and the whitespace between the words it leaves; the text itself
/// when there is none. A change across a line break or tab is not made: the
/// break is not the speaker's to lose.
fn splice(text: &str, toks: &[Tok<'_>], changes: Vec<Change>) -> String {
    let changes: Vec<Change> = changes
        .into_iter()
        .filter(|c| !spans_structure(toks, c.from, c.len))
        .collect();
    if changes.is_empty() {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut at = 0;
    let mut put = |gap: &str, piece: &str| {
        if !out.is_empty() {
            out.push_str(if gap.is_empty() { " " } else { gap });
        }
        out.push_str(piece);
    };
    let render = |t: &Tok<'_>| format!("{}{}{}", t.lead, t.word, t.trail);
    for change in changes {
        for t in toks.get(at..change.from).unwrap_or_default() {
            put(t.gap, &render(t));
        }
        if let (Some(first), Some(last)) = (
            toks.get(change.from),
            (change.from + change.len)
                .checked_sub(1)
                .and_then(|i| toks.get(i)),
        ) {
            put(
                first.gap,
                &format!("{}{}{}", first.lead, change.word, last.trail),
            );
        }
        at = change.from + change.len;
    }
    for t in toks.get(at..).unwrap_or_default() {
        put(t.gap, &render(t));
    }
    keep_ends(text, &out)
}

/// `new` with the whitespace `text` began and ended with.
fn keep_ends(text: &str, new: &str) -> String {
    let lead = text
        .get(..text.len() - text.trim_start().len())
        .unwrap_or_default();
    let tail = text.get(text.trim_end().len()..).unwrap_or_default();
    format!("{lead}{new}{tail}")
}

/// Whether nothing but spaces separates `toks[at]` from the token after it.
fn joined(toks: &[Tok<'_>], at: usize) -> bool {
    toks.get(at).is_some_and(|cur| cur.trail.is_empty())
        && toks.get(at + 1).is_some_and(|next| next.lead.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whitespace a step did not change is kept as written, and a run a
    /// line break or tab splits is left alone rather than joined over it.
    #[test]
    fn a_rule_keeps_the_breaks_and_tabs_between_the_words_it_leaves() {
        for (rule, said, typed) in [
            ("emoji", "a\n\nb thumbs up emoji\tc", "a\n\nb 👍\tc"),
            ("emoji", "a\nthumbs\nup emoji", "a\nthumbs\nup emoji"),
            ("numbers", "x\ny twenty five", "x\ny 25"),
            ("numbers", "twenty\nfive", "twenty\nfive"),
            ("addresses", "x\n\ty at b dot com\n", "x\n\ty@b.com\n"),
        ] {
            assert_eq!(by_name(rule).unwrap()(said), typed, "{said:?}");
        }
    }

    /// Every rule's before and after as Settings shows it is what the rule
    /// does.
    #[test]
    fn the_examples_the_snap_declares_are_what_the_rules_do() {
        let snap = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../text-snap/models/tasks.json");
        let Ok(json) = std::fs::read_to_string(&snap) else {
            return eprintln!("skipped: no {}", snap.display());
        };
        let tasks: Vec<myna_graphs::text_wire::Task> = serde_json::from_str(&json).unwrap();
        let mut checked = 0;
        for task in tasks {
            let Some(rule) = by_name(task.task.trim_start_matches("text.")) else {
                continue;
            };
            let example = task.example.expect("a rule shows an example");
            assert_eq!(rule(&example.before), example.after, "{}", task.task);
            checked += 1;
        }
        assert_eq!(checked, 3);
    }
}
