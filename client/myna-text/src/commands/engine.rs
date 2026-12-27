//! Applying a language's table to what the speech model wrote. Nothing here
//! knows a language.
//!
//! A command fires only when it stands alone between the model's own marks
//! or the ends of the text: the clause it sits in holds nothing else. The
//! model marks the pause the speaker made around a command ("Hello,
//! brackets. Just testing."), so "a new line of products" and "add a comma
//! after that" stay words, with no lists of the words around. A quote or
//! bracket pair is the exception: its opener and closer a few words apart
//! in one sentence are commands without the pauses ([`mark_pairs`]).

use super::table::{Entry, Table, fold, is_mark};

/// Marks that end a sentence, in any script. One before a command stays;
/// any other mark next to a command is the model's pause and goes.
const STOPS: &[char] = &[
    '.', '!', '?', '\u{2026}', '\u{3002}', '\u{ff01}', '\u{ff1f}', '\u{ff0e}', '\u{0964}',
    '\u{0965}', '\u{061f}', '\u{06d4}', '\u{203c}', '\u{2047}', '\u{2048}', '\u{2049}',
];

/// Marks inside a clause. A run that types only these or [`STOPS`] is
/// punctuation the speaker asked for, so it takes the place of the model's
/// mark before it: "Tab. Comma. Good" is "Tab, good", not "Tab., Good".
const CLAUSE: &[char] = &[
    ',', ';', ':', '\u{3001}', '\u{ff0c}', '\u{ff1b}', '\u{ff1a}', '\u{060c}', '\u{061b}',
];

fn is_punctuation(run: &[&Entry]) -> bool {
    run.iter().all(|entry| {
        let mut chars = entry.text.chars().filter(|c| !c.is_whitespace()).peekable();
        chars.peek().is_some() && chars.all(|c| STOPS.contains(&c) || CLAUSE.contains(&c))
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Space,
    Mark,
    Word,
}

struct Tok {
    kind: Kind,
    start: usize,
    end: usize,
}

fn class(c: char) -> Kind {
    if c.is_whitespace() {
        Kind::Space
    } else if is_mark(c) {
        Kind::Mark
    } else {
        Kind::Word
    }
}

/// Words, spaces and marks, each a run; without word spaces every
/// character is a word of its own.
fn tokens(text: &str, spaces: bool) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    for (start, c) in text.char_indices() {
        let (kind, end) = (class(c), start + c.len_utf8());
        match out.last_mut() {
            Some(last) if last.kind == kind && (kind != Kind::Word || spaces) => last.end = end,
            _ => out.push(Tok { kind, start, end }),
        }
    }
    out
}

/// The entries of `groups`, longest phrase first.
fn commands<'a>(table: &'a Table, groups: &[String]) -> Vec<&'a Entry> {
    let mut found: Vec<&Entry> = table
        .groups
        .iter()
        .filter(|g| groups.contains(&g.name))
        .flat_map(|g| g.entries.iter())
        .collect();
    found.sort_by_key(|e| std::cmp::Reverse(e.said.len()));
    found
}

/// The commands that say all of `words`, in order, if any do.
fn decompose<'a>(words: &[String], commands: &[&'a Entry]) -> Option<Vec<&'a Entry>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(rest) = words.get(at..) {
        if rest.is_empty() {
            break;
        }
        let command = commands.iter().find(|e| rest.starts_with(&e.said))?;
        at += command.said.len();
        found.push(*command);
    }
    Some(found).filter(|f| !f.is_empty())
}

/// A run of commands, what it types and how it joins its neighbours.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent token join and casing flags"
)]
struct Typed {
    text: String,
    glue_before: bool,
    glue_after: bool,
    capital: bool,
    /// The word after it loses the capital the model gave it.
    lower: bool,
    /// The bytes of the text it replaces, with the marks beside it.
    span: (usize, usize),
}

fn typed(run: &[&Entry], spaces: bool, span: (usize, usize)) -> Typed {
    let mut text = String::new();
    for (i, entry) in run.iter().enumerate() {
        let prev_glue = i
            .checked_sub(1)
            .and_then(|p| run.get(p))
            .is_some_and(|e| e.glue_after);
        let glued = i == 0 || prev_glue || entry.glue_before || !spaces;
        if !glued {
            text.push(' ');
        }
        text.push_str(&entry.text);
    }
    let first = run.first().copied();
    let last = run.last().copied();
    Typed {
        text,
        glue_before: first.is_some_and(|e| e.glue_before),
        glue_after: last.is_some_and(|e| e.glue_after),
        capital: last.is_some_and(|e| e.capital),
        lower: false,
        span,
    }
}

/// An opener binds to the words after it, so it needs the model's pause
/// only before it.
fn is_opener(entry: &Entry) -> bool {
    entry.glue_after && !entry.glue_before && !is_punctuation(&[entry])
}

/// A closer binds to the words before it.
fn is_closer(entry: &Entry) -> bool {
    entry.glue_before && !entry.glue_after && !is_punctuation(&[entry])
}

/// The longest run of openers, and of closers if something is `open`, that
/// starts `words`, with words after it. A closer with nothing to close
/// stays a word: "Please, close quote requests".
fn prefix<'a>(words: &[String], commands: &[&'a Entry], open: usize) -> Option<Vec<&'a Entry>> {
    let usable: Vec<&Entry> = commands
        .iter()
        .copied()
        .filter(|e| is_opener(e) || open > 0 && is_closer(e))
        .collect();
    (1..words.len())
        .rev()
        .find_map(|n| words.get(..n).and_then(|head| decompose(head, &usable)))
}

/// Whether `word` takes its capital with it: "I", "I'll", "NASA", "iPhone".
fn keeps_capital(word: &str) -> bool {
    let mut letters = word.chars().filter(|c| c.is_alphabetic());
    let first = letters.next();
    let rest: Vec<char> = letters.collect();
    first == Some('I')
        && (rest.is_empty()
            || word
                .get(1..)
                .is_some_and(|tail| tail.starts_with(['\'', '\u{2019}'])))
        || rest.iter().any(|c| c.is_uppercase())
}

/// Marks that open a question or an exclamation in Spanish and leave the
/// first letter after them the one to change: "¿Puedes", "¡Hola". Quotes and
/// brackets are not here: what follows them is a name or a title as often as
/// a sentence.
const OPENERS: &[char] = &['\u{bf}', '\u{a1}'];

/// Where the first letter of `body` is, past any [`OPENERS`].
fn first_letter(body: &str) -> Option<usize> {
    for (i, c) in body.char_indices() {
        if c.is_alphabetic() {
            return Some(i);
        }
        if !OPENERS.contains(&c) {
            return None;
        }
    }
    None
}

fn lowercase(text: &str) -> String {
    let lead = text.len() - text.trim_start().len();
    let (prefix, body) = text.split_at_checked(lead).unwrap_or(("", text));
    let word = body.split_whitespace().next().unwrap_or("");
    let Some(at) = first_letter(body) else {
        return text.to_owned();
    };
    let (opening, letters) = body.split_at(at);
    let mut rest = letters.chars();
    match rest.next() {
        Some(first) if first.is_uppercase() && !keeps_capital(word) => {
            format!("{prefix}{opening}{}{}", first.to_lowercase(), rest.as_str())
        }
        _ => text.to_owned(),
    }
}

fn capitalise(text: &str) -> String {
    let lead = text.len() - text.trim_start().len();
    let (prefix, body) = text.split_at_checked(lead).unwrap_or(("", text));
    let Some(at) = first_letter(body) else {
        return text.to_owned();
    };
    let (opening, letters) = body.split_at(at);
    let mut rest = letters.chars();
    match rest.next() {
        Some(first) => format!("{prefix}{opening}{}{}", first.to_uppercase(), rest.as_str()),
        None => text.to_owned(),
    }
}

/// How the next text joins what was typed before it.
#[derive(Clone, Copy, PartialEq)]
enum Join {
    Free,
    Glued,
    Spaced,
}

/// The most words a quote or bracket pair may hold and still be read as one
/// without the model's pauses around its commands.
const PAIR_WORDS: usize = 12;

/// `text` with the pauses the model left out around a pair of commands
/// marked in: an opener and a closer of one group, a few words apart in one
/// sentence ("a quote personalised end quote class"). A pair is a command
/// even unmarked; a lone "quote" or "open bracket" in a clause is a word.
fn mark_pairs(table: &Table, groups: &[String], text: &str) -> String {
    if !table.spaces {
        return text.to_owned();
    }
    let toks = tokens(text, true);
    let words: Vec<(usize, String)> = toks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.kind == Kind::Word)
        .map(|(i, t)| (i, fold(text.get(t.start..t.end).unwrap_or_default())))
        .collect();
    let said: Vec<String> = words.iter().map(|(_, w)| w.clone()).collect();
    let stop_between = |a: usize, b: usize| {
        let (from, to) = (
            words.get(a).map_or(0, |w| w.0),
            words.get(b).map_or(0, |w| w.0),
        );
        toks.get(from..to).is_some_and(|run| {
            run.iter().any(|t| {
                t.kind == Kind::Mark && text.get(t.start..t.end).is_some_and(|m| m.contains(STOPS))
            })
        })
    };
    let found = |at: usize, entries: &[&Entry]| {
        entries
            .iter()
            .filter(|e| said.get(at..).is_some_and(|rest| rest.starts_with(&e.said)))
            .map(|e| e.said.len())
            .max()
    };
    // Where a pause goes: before a word (true) or after it (false), by byte.
    let mut pauses: Vec<(usize, bool)> = Vec::new();
    let tok = |w: usize| words.get(w).and_then(|(i, _)| toks.get(*i));
    for group in table.groups.iter().filter(|g| groups.contains(&g.name)) {
        let openers: Vec<&Entry> = group.entries.iter().filter(|e| is_opener(e)).collect();
        let closers: Vec<&Entry> = group.entries.iter().filter(|e| is_closer(e)).collect();
        let mut at = 0;
        while at < said.len() {
            let Some(open) = found(at, &openers) else {
                at += 1;
                continue;
            };
            let inside = at + open;
            let close = (inside + 1..=(inside + PAIR_WORDS).min(said.len()))
                .find_map(|c| found(c, &closers).map(|n| (c, n)));
            let Some((c, n)) = close.filter(|&(c, _)| !stop_between(at, c)) else {
                at += 1;
                continue;
            };
            pauses.extend(tok(at).map(|t| (t.start, true)));
            pauses.extend(tok(c).map(|t| (t.start, true)));
            pauses.extend(tok(c + n - 1).map(|t| (t.end, false)));
            at = c + n;
        }
    }
    pauses.sort_unstable();
    pauses.dedup();
    let mut out = String::with_capacity(text.len() + pauses.len() * 2);
    let mut last = 0;
    for (at, before) in pauses {
        out.push_str(text.get(last..at).unwrap_or_default());
        last = at;
        if before {
            let kept = out.trim_end().len();
            if kept > 0 && !out.trim_end().ends_with(is_mark) {
                out.truncate(kept);
                out.push_str(", ");
            }
        } else if !text
            .get(at..)
            .is_some_and(|t| t.trim_start().starts_with(is_mark) || t.trim().is_empty())
        {
            out.push(',');
        }
    }
    out.push_str(text.get(last..).unwrap_or_default());
    out
}

/// What applying a table produced: the typed text and the phrases of the
/// commands that fired, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Applied {
    pub text: String,
    pub fired: Vec<String>,
}

/// `text` with the commands of the `groups` that are on typed out, and the
/// phrases of those that fired.
pub(super) fn apply(table: &Table, groups: &[String], text: &str) -> Applied {
    let marked = mark_pairs(table, groups, text);
    apply_marked(table, groups, &marked)
}

fn collect_literal_cuts(
    table: &Table,
    commands: &[&Entry],
    text: &str,
    toks: &[Tok],
    clause: &[usize],
    words: &[String],
    cuts: &mut Vec<(usize, usize)>,
) {
    // "literal" before a command: the command's words are typed.
    for from in 0..words.len() {
        for said in &table.literal {
            let after = from + said.len();
            let named = words.get(from..).is_some_and(|w| w.starts_with(said))
                && words
                    .get(after..)
                    .is_some_and(|w| commands.iter().any(|e| w.starts_with(&e.said)));
            if named {
                if let (Some(first_tok), Some(last_tok)) = (
                    clause.get(from).and_then(|&i| toks.get(i)),
                    after
                        .checked_sub(1)
                        .and_then(|i| clause.get(i))
                        .and_then(|&i| toks.get(i)),
                ) {
                    let space = text
                        .get(last_tok.end..)
                        .and_then(|s| s.chars().next())
                        .filter(|c| *c == ' ');
                    let to = last_tok.end + space.map_or(0, char::len_utf8);
                    cuts.push((first_tok.start, to));
                }
            }
        }
    }
}

fn build_fired_command(
    table: &Table,
    text: &str,
    toks: &[Tok],
    fired: &[Typed],
    run: &[&Entry],
    first: usize,
    last: usize,
) -> Typed {
    let tok_text = |t: &Tok| text.get(t.start..t.end).unwrap_or_default();
    // The mark before stays if it ends a sentence, unless the run is
    // punctuation that replaces it; the one after goes. The spaces
    // between are the commands' own.
    let mut before = first;
    while before > 0 && toks.get(before - 1).is_some_and(|t| t.kind == Kind::Space) {
        before -= 1;
    }
    if before > 0 {
        if let Some(mark) = toks.get(before - 1).filter(|t| t.kind == Kind::Mark) {
            if !tok_text(mark).contains(STOPS) || is_punctuation(run) {
                before -= 1;
            }
        }
    }
    let mut after = last + 1;
    while toks.get(after).is_some_and(|t| t.kind == Kind::Space) {
        after += 1;
    }
    // A closer keeps the model's full stop after it, unless one
    // stands before it already.
    let first_entry = run.first().copied();
    let last_entry = run.last().copied();
    let closer = first_entry.is_some_and(|e| e.glue_before)
        && !last_entry.is_some_and(|e| e.glue_after)
        && !is_punctuation(run);
    let first_start = toks.get(first).map_or(0, |t| t.start);
    let typed_stop = fired.last().is_some_and(|p| {
        p.text.ends_with(STOPS)
            && text
                .get(p.span.1..first_start)
                .is_some_and(|s| s.chars().all(|c| class(c) != Kind::Word))
    });
    let stopped = typed_stop
        || before > 0
            && toks.get(before).is_some_and(|t| t.kind != Kind::Mark)
            && toks
                .get(before - 1)
                .is_some_and(|t| t.kind == Kind::Mark && tok_text(t).contains(STOPS));
    let last_end = toks.get(last).map_or(0, |t| t.end);
    let end = match toks.get(after) {
        Some(mark)
            if mark.kind == Kind::Mark
                && !(closer && !stopped && tok_text(mark).contains(STOPS)) =>
        {
            mark.end
        }
        _ => last_end,
    };
    let span = (toks.get(before).map_or(0, |t| t.start), end);
    let mut done = typed(run, table.spaces, span);
    let ends_sentence = |i: usize| toks.get(i).is_some_and(|t| tok_text(t).contains(STOPS));
    let swallowed = toks
        .get(after)
        .is_some_and(|m| m.kind == Kind::Mark && m.end == end && ends_sentence(after));
    done.lower = swallowed && !done.capital && is_punctuation(run) && !done.text.ends_with(STOPS);
    let opens = first_entry.is_some_and(|e| e.glue_after && !e.glue_before) && !done.capital;
    let starts = (0..first)
        .rev()
        .find(|&i| toks.get(i).is_some_and(|t| t.kind != Kind::Space))
        .is_none_or(|i| toks.get(i).is_some_and(|t| t.kind == Kind::Mark) && ends_sentence(i));
    let capped = text
        .get(first_start..)
        .and_then(|s| s.chars().next())
        .is_some_and(char::is_uppercase);
    done.capital = done.capital || (opens && starts && capped);
    done
}

fn assemble_output(
    text: &str,
    use_spaces: bool,
    fired: &[Typed],
    cuts: &[(usize, usize)],
) -> String {
    // The text between two spans, with the literal's word cut out.
    let plain = |from: usize, to: usize| -> String {
        let mut out = String::new();
        let mut at = from;
        for &(start, end) in cuts.iter().filter(|(s, e)| *s >= from && *e <= to) {
            out.push_str(text.get(at..start).unwrap_or_default());
            at = end;
        }
        out.push_str(text.get(at..to).unwrap_or_default());
        out
    };
    let mut out = String::new();
    let (mut join, mut capital, mut lower) = (Join::Free, false, false);
    let mut cursor = 0;
    let place = |out: &mut String,
                 part: String,
                 glue_next: bool,
                 join: &mut Join,
                 capital: &mut bool,
                 lower: &mut bool| {
        let mut part = match join {
            Join::Free => part,
            Join::Glued => part.trim_start().to_owned(),
            Join::Spaced if part.trim().is_empty() => String::new(),
            Join::Spaced if part.starts_with(STOPS) => part,
            Join::Spaced => format!(" {}", part.trim_start()),
        };
        if glue_next {
            part = part.trim_end().to_owned();
        }
        if *capital && !part.trim().is_empty() {
            part = capitalise(&part);
            *capital = false;
        } else if *lower && !part.trim().is_empty() {
            part = lowercase(&part);
        }
        if !part.trim().is_empty() {
            *lower = false;
            *join = Join::Free;
        }
        out.push_str(&part);
    };
    for command in fired {
        let before = plain(cursor, command.span.0.max(cursor));
        place(
            &mut out,
            before,
            command.glue_before,
            &mut join,
            &mut capital,
            &mut lower,
        );
        let spaced = !out.trim().is_empty() && !out.ends_with(char::is_whitespace);
        if spaced && use_spaces && !command.glue_before && join != Join::Glued {
            out.push(' ');
        }
        out.push_str(&command.text);
        join = if command.glue_after || !use_spaces {
            Join::Glued
        } else {
            Join::Spaced
        };
        capital = command.capital || (capital && command.glue_before);
        lower = command.lower && !capital;
        cursor = command.span.1.max(cursor);
    }
    let rest = plain(cursor, text.len());
    place(&mut out, rest, false, &mut join, &mut capital, &mut lower);
    out
}

fn apply_marked(table: &Table, groups: &[String], text: &str) -> Applied {
    let toks = tokens(text, table.spaces);
    let commands = commands(table, groups);
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    let mut fired: Vec<Typed> = Vec::new();
    let mut phrases: Vec<String> = Vec::new();
    let mut at = 0;
    let mut open = 0usize;
    let tok_text = |t: &Tok| text.get(t.start..t.end).unwrap_or_default();
    while let Some(cur) = toks.get(at) {
        if cur.kind == Kind::Mark {
            at += 1;
            continue;
        }
        let end = (at..toks.len())
            .find(|&i| toks.get(i).is_some_and(|t| t.kind == Kind::Mark))
            .unwrap_or(toks.len());
        let clause: Vec<usize> = (at..end)
            .filter(|&i| toks.get(i).is_some_and(|t| t.kind == Kind::Word))
            .collect();
        let words: Vec<String> = clause
            .iter()
            .map(|&i| fold(toks.get(i).map_or("", tok_text)))
            .collect();
        collect_literal_cuts(table, &commands, text, &toks, &clause, &words, &mut cuts);
        let left_mark = (0..at)
            .rev()
            .find(|&i| toks.get(i).is_some_and(|t| t.kind != Kind::Space))
            .is_some_and(|i| toks.get(i).is_some_and(|t| t.kind == Kind::Mark));
        let found = decompose(&words, &commands)
            .map(|run| (run, words.len()))
            .or_else(|| {
                let run = prefix(&words, &commands, open).filter(|_| left_mark)?;
                let used: usize = run.iter().map(|e| e.said.len()).sum();
                Some((run, used))
            });
        if let Some((run, used)) = found {
            let Some((&first, &last)) = clause
                .first()
                .zip(used.checked_sub(1).and_then(|i| clause.get(i)))
            else {
                at = end;
                continue;
            };
            let done = build_fired_command(table, text, &toks, &fired, &run, first, last);
            for entry in &run {
                phrases.push(entry.phrase(table.spaces));
                open = if is_opener(entry) {
                    open + 1
                } else if is_closer(entry) {
                    open.saturating_sub(1)
                } else {
                    open
                };
            }
            fired.push(done);
        }
        at = end.max(at + 1);
    }
    if fired.is_empty() && cuts.is_empty() {
        return Applied {
            text: text.to_owned(),
            fired: Vec::new(),
        };
    }
    Applied {
        text: assemble_output(text, table.spaces, &fired, &cuts),
        fired: phrases,
    }
}
