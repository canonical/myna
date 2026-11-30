//! English formatting rules: numbers as digits, email and web addresses,
//! emoji and spoken punctuation. Each reads what a speech model wrote, with
//! its capitals and punctuation, and changes only what it is sure was meant:
//! a missed conversion is typed as said, a wrong one corrupts the text.
//!
//! A rule sees one piece of a dictation at a time, so a phrase split across
//! two pieces is typed as said.

use std::path::Path;
use std::time::Instant;

use myna_core::text_wire::Capability;

use crate::models::Manifest;
use crate::provider::{Model, Params, Refused};

mod address;
mod emoji;
mod number;
mod punctuation;

type Rule = fn(&str) -> String;

struct Rules {
    capability: Capability,
    rule: Rule,
}

/// The model of a `format` manifest, whose `rule` names which one.
pub fn build(_: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
    let rule = by_name(manifest.get("rule")?).ok_or("unknown rule")?;
    Ok(Box::new(Rules {
        capability: manifest.capability,
        rule,
    }))
}

fn by_name(name: &str) -> Option<Rule> {
    match name {
        "numbers" => Some(number::apply),
        "addresses" => Some(address::apply),
        "emoji" => Some(emoji::apply),
        "punctuation" => Some(punctuation::apply),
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

    fn run(&mut self, text: &str, _: &Params, _: Instant) -> Result<String, Refused> {
        Ok((self.rule)(text))
    }
}

const MARKS: &[char] = &['.', ',', ';', ':', '!', '?', '\u{2026}'];
const OPENERS: &[char] = &['"', '\'', '(', '[', '\u{201c}', '\u{2018}'];
const CLOSERS: &[char] = &['"', '\'', ')', ']', '\u{201d}', '\u{2019}'];

/// A whitespace-delimited word and the marks around it.
#[derive(Clone, Debug)]
struct Tok<'a> {
    lead: &'a str,
    word: &'a str,
    trail: &'a str,
    /// The word lowercased, for looking up.
    key: String,
}

fn tokens(text: &str) -> Vec<Tok<'_>> {
    text.split_whitespace()
        .map(|raw| {
            let body = raw.trim_start_matches(OPENERS);
            let lead = &raw[..raw.len() - body.len()];
            let end = body
                .trim_end_matches(|c| MARKS.contains(&c) || CLOSERS.contains(&c))
                .len();
            // "p.m." keeps its last full stop as part of the word.
            let dotted = body[..end].contains('.') && body[end..].starts_with('.');
            let end = if dotted && end <= 3 { end + 1 } else { end };
            Tok {
                lead,
                word: &body[..end],
                trail: &body[end..],
                key: body[..end].to_lowercase(),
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

/// `text` with each change applied, keeping the marks around the run it
/// replaces; the text itself when there is none.
fn splice(text: &str, toks: &[Tok<'_>], changes: Vec<Change>) -> String {
    if changes.is_empty() {
        return text.to_owned();
    }
    let mut words = Vec::new();
    let mut at = 0;
    let render = |t: &Tok<'_>| format!("{}{}{}", t.lead, t.word, t.trail);
    for change in changes {
        words.extend(toks[at..change.from].iter().map(render));
        let (first, last) = (&toks[change.from], &toks[change.from + change.len - 1]);
        words.push(format!("{}{}{}", first.lead, change.word, last.trail));
        at = change.from + change.len;
    }
    words.extend(toks[at..].iter().map(render));
    keep_ends(text, &words.join(" "))
}

/// `new` with the whitespace `text` began and ended with.
fn keep_ends(text: &str, new: &str) -> String {
    let lead = &text[..text.len() - text.trim_start().len()];
    let tail = &text[text.trim_end().len()..];
    format!("{lead}{new}{tail}")
}

/// Whether nothing but spaces separates `toks[at]` from the token after it.
fn joined(toks: &[Tok<'_>], at: usize) -> bool {
    toks[at].trail.is_empty() && toks.get(at + 1).is_some_and(|next| next.lead.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every rule's before and after as Settings shows it is what the rule
    /// does.
    #[test]
    fn the_examples_the_snap_declares_are_what_the_rules_do() {
        let snap = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../text-snap/models/tasks.json");
        let Ok(json) = std::fs::read_to_string(&snap) else {
            return eprintln!("skipped: no {}", snap.display());
        };
        let tasks: Vec<myna_core::text_wire::Task> = serde_json::from_str(&json).unwrap();
        let mut checked = 0;
        for task in tasks {
            let Some(rule) = by_name(task.task.trim_start_matches("text.")) else {
                continue;
            };
            let example = task.example.expect("a rule shows an example");
            assert_eq!(rule(&example.before), example.after, "{}", task.task);
            checked += 1;
        }
        assert_eq!(checked, 4);
    }
}
