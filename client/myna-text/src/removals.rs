//! Words and phrases the user asked a cleanup step to scratch, for the
//! ones a speech model keeps inventing ("Yeah." at the end of a Parakeet
//! dictation). The rows come from the step's `remove` setting, a table of
//! `pattern = where[<tab>regex]` lines (`myna_graphs::table_diff`): where is
//! `anywhere` (the default), `end` or `start`; a row is plain text, matched
//! without regard to case, unless its regex cell is `true`. Matching is the
//! `regex` crate's, linear in the text, with the size limits Settings checks
//! against.

use myna_graphs::step_options::compile_user_regex;
use myna_graphs::table_diff;
use regex::Regex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Where {
    Anywhere,
    Start,
    End,
}

pub(crate) struct Removal {
    re: Regex,
    at: Where,
}

/// Marks the model puts after a phrase that go with it when it leaves.
const TRAILING: &str = ".!?\u{2026},;:";
const STOPS: &[char] = &['.', '!', '?', '\u{2026}'];

/// The rows of `table`. Refused, with nothing applied, if one does not read.
pub(crate) fn parse(table: &str) -> Result<Vec<Removal>, String> {
    let diff = table_diff::parse(table).map_err(|e| e.to_string())?;
    let mut found = Vec::new();
    for row in &diff.rows {
        let mut cells = row.value.split('\t');
        let at = match cells.next().unwrap_or_default() {
            "" | "anywhere" => Where::Anywhere,
            "start" => Where::Start,
            "end" => Where::End,
            other => return Err(format!("unknown place {other:?}")),
        };
        let pattern = if cells.next() == Some("true") {
            row.key.clone()
        } else {
            plain(&row.key)
        };
        let composed = match at {
            Where::Anywhere => format!("(?i)(?:{pattern})"),
            Where::Start => format!("(?i)\\A\\s*(?:{pattern})"),
            Where::End => format!("(?i)(?:{pattern})[{TRAILING}\\s]*\\z"),
        };
        let re = compile_user_regex(&composed)?;
        found.push(Removal { re, at });
    }
    Ok(found)
}

/// A literal as a pattern; a word edge only where the phrase has a word
/// character at that end, so "yeah" is not found inside "yeahs".
fn plain(text: &str) -> String {
    let edge = |c: Option<char>| {
        if c.is_some_and(char::is_alphanumeric) {
            "\\b"
        } else {
            ""
        }
    };
    let (first, last) = (text.chars().next(), text.chars().next_back());
    format!("{}{}{}", edge(first), regex::escape(text), edge(last))
}

/// `text` without what `removals` name. A dangling comma is dropped where a
/// phrase left the end, its sentence mark kept; a sentence that a removal
/// left at the start of the text starts with a capital.
pub(crate) fn apply(removals: &[Removal], text: &str) -> String {
    let mut text = text.to_owned();
    for removal in removals {
        text = remove_one(removal, &text);
    }
    text
}

fn remove_one(removal: &Removal, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut cut_end_mark = None;
    let mut cut_start = false;
    for found in removal.re.find_iter(text) {
        let (mut from, mut to) = (found.start(), found.end());
        let before = text.get(..from).unwrap_or_default();
        let at_start = before.trim().is_empty();
        cut_start |= at_start;
        if at_start {
            // Leading space and what follows it go too.
            let after = text.get(to..).unwrap_or_default();
            to += after.len() - after.trim_start().len();
            from = 0;
        } else {
            from -= before.len() - before.trim_end().len();
        }
        if from < last {
            continue;
        }
        out.push_str(text.get(last..from).unwrap_or_default());
        if removal.at == Where::End {
            cut_end_mark = text
                .get(found.start()..to)
                .unwrap_or_default()
                .chars()
                .rev()
                .find(|c| STOPS.contains(c));
        }
        last = to;
    }
    out.push_str(text.get(last..).unwrap_or_default());
    if last == 0 {
        return out;
    }
    if removal.at == Where::End || out.trim_end().len() < out.len() {
        let kept = out
            .trim_end()
            .trim_end_matches([',', ';', ':'])
            .trim_end()
            .to_owned();
        let stops = kept.ends_with(STOPS) || kept.is_empty();
        out = match cut_end_mark {
            Some(mark) if !stops => format!("{kept}{mark}"),
            _ => kept,
        };
    }
    if cut_start {
        out = capitalise_first(&out);
    }
    out
}

/// The text with its first letter in capitals, for a sentence that a removal
/// left at the start.
fn capitalise_first(text: &str) -> String {
    let start = text.len() - text.trim_start().len();
    let (prefix, body) = text.split_at_checked(start).unwrap_or(("", text));
    let mut chars = body.chars();
    match chars.next() {
        Some(c) if c.is_lowercase() => {
            format!("{prefix}{}{}", c.to_uppercase(), chars.as_str())
        }
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row with nothing after the phrase says only what to scratch.
    fn run(table: &str, text: &str) -> String {
        let rows: Vec<String> = table
            .lines()
            .map(|l| {
                if l.contains('=') {
                    l.to_owned()
                } else {
                    format!("{l} =")
                }
            })
            .collect();
        apply(&parse(&rows.join("\n")).unwrap(), text)
    }

    #[test]
    fn a_phrase_at_the_end_goes_with_its_space_and_the_sentence_stays_closed() {
        assert_eq!(run("Yeah. = end", "That works. Yeah."), "That works.");
        assert_eq!(run("Yeah. = end", "That works. yeah."), "That works.");
        assert_eq!(run("yeah = end", "That works, yeah."), "That works.");
        assert_eq!(run("yeah = end", "Okay, yeah"), "Okay");
    }

    #[test]
    fn a_phrase_anywhere_goes_from_the_middle_without_leaving_two_spaces() {
        assert_eq!(
            run("Yeah.", "We met. Yeah. Then we left."),
            "We met. Then we left."
        );
        assert_eq!(
            run("Yeah.", "We met. Yeah. Then we left. Yeah."),
            "We met. Then we left."
        );
        assert_eq!(run("Yeah.", "Yeah. We met."), "We met.");
        assert_eq!(run("Yeah.", "yeah. we met."), "We met.");
    }

    #[test]
    fn a_phrase_at_the_start_leaves_a_text_that_starts_with_a_capital() {
        assert_eq!(
            run("so anyway = start", "So anyway we left. So anyway."),
            "We left. So anyway."
        );
        assert_eq!(
            run("thank you = start", "Hello. Thank you."),
            "Hello. Thank you."
        );
    }

    #[test]
    fn plain_text_is_not_a_pattern_and_does_not_match_inside_a_word() {
        assert_eq!(run("a.c", "abc and a.c"), "abc and");
        assert_eq!(
            run("yeah", "Yeahs and yeah and eyeah."),
            "Yeahs and and eyeah."
        );
        assert_eq!(run("(oops", "Say (oops there"), "Say there");
    }

    #[test]
    fn a_regular_expression_matches_as_written_and_ignores_case_unless_told_not_to() {
        assert_eq!(run("yeah\\.?$ = anywhere\ttrue", "Fine. YEAH."), "Fine.");
        assert_eq!(
            run("(?-i)Yeah = anywhere\ttrue", "yeah. Yeah. ok"),
            "yeah.. ok"
        );
        assert_eq!(
            run("um+h? = anywhere\ttrue", "Well umm that is um fine."),
            "Well that is fine."
        );
    }

    #[test]
    fn several_rows_apply_in_turn_and_nothing_matching_changes_nothing() {
        let table = "Yeah. = end\nbasically\n";
        assert_eq!(run(table, "It basically works. Yeah."), "It works.");
        assert_eq!(run(table, "It works."), "It works.");
        assert_eq!(apply(&[], "Same."), "Same.");
        assert_eq!(run("Yeah. = end", ""), "");
    }

    #[test]
    fn a_row_that_does_not_read_is_refused_and_never_breaks_a_dictation() {
        assert!(parse("(oops = anywhere\ttrue").is_err());
        assert!(parse("x = sideways").is_err());
        assert!(parse("x = anywhere\ttrue\n").is_ok());
        assert!(parse("a{1000}{1000} = anywhere\ttrue").is_err());
        assert!(parse("no equals").is_err());
        assert_eq!(parse("").unwrap().len(), 0);
    }

    #[test]
    fn text_with_line_breaks_and_other_scripts_keeps_them() {
        assert_eq!(
            run("Yeah. = end", "Dear Sam\nThanks. Yeah."),
            "Dear Sam\nThanks."
        );
        assert_eq!(run("是的。", "我们走吧。是的。好"), "我们走吧。好");
    }
}
