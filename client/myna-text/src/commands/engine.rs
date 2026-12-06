//! Applying a language's table to what the speech model wrote. Nothing here
//! knows a language.
//!
//! A command fires only when it stands alone between the model's own marks
//! or the ends of the text: the clause it sits in holds nothing else. The
//! model marks the pause the speaker made around a command ("Hello,
//! brackets. Just testing."), so "a new line of products" and "add a comma
//! after that" stay words, with no lists of the words around.

use super::table::{fold, is_mark, Entry, Table};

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
    while at < words.len() {
        let command = commands.iter().find(|e| words[at..].starts_with(&e.said))?;
        at += command.said.len();
        found.push(*command);
    }
    Some(found).filter(|f| !f.is_empty())
}

/// A run of commands, what it types and how it joins its neighbours.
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
        let glued = i == 0 || run[i - 1].glue_after || entry.glue_before || !spaces;
        if !glued {
            text.push(' ');
        }
        text.push_str(&entry.text);
    }
    let (first, last) = (run[0], run[run.len() - 1]);
    Typed {
        text,
        glue_before: first.glue_before,
        glue_after: last.glue_after,
        capital: last.capital,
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
        .find_map(|n| decompose(&words[..n], &usable))
}

/// Whether `word` takes its capital with it: "I", "I'll", "NASA", "iPhone".
fn keeps_capital(word: &str) -> bool {
    let mut letters = word.chars().filter(|c| c.is_alphabetic());
    let first = letters.next();
    let rest: Vec<char> = letters.collect();
    first == Some('I') && (rest.is_empty() || word[1..].starts_with(['\'', '\u{2019}']))
        || rest.iter().any(|c| c.is_uppercase())
}

fn lowercase(text: &str) -> String {
    let lead = text.len() - text.trim_start().len();
    let word = text[lead..].split_whitespace().next().unwrap_or("");
    let mut rest = text[lead..].chars();
    match rest.next() {
        Some(first) if first.is_uppercase() && !keeps_capital(word) => {
            format!("{}{}{}", &text[..lead], first.to_lowercase(), rest.as_str())
        }
        _ => text.to_owned(),
    }
}

fn capitalise(text: &str) -> String {
    let lead = text.len() - text.trim_start().len();
    let mut rest = text[lead..].chars();
    match rest.next() {
        Some(first) => format!("{}{}{}", &text[..lead], first.to_uppercase(), rest.as_str()),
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

/// `text` with the commands of the `groups` that are on typed out.
pub(super) fn apply(table: &Table, groups: &[String], text: &str) -> String {
    let toks = tokens(text, table.spaces);
    let commands = commands(table, groups);
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    let mut fired: Vec<Typed> = Vec::new();
    let mut at = 0;
    let mut open = 0usize;
    while at < toks.len() {
        if toks[at].kind == Kind::Mark {
            at += 1;
            continue;
        }
        let end = (at..toks.len())
            .find(|&i| toks[i].kind == Kind::Mark)
            .unwrap_or(toks.len());
        let clause: Vec<usize> = (at..end).filter(|&i| toks[i].kind == Kind::Word).collect();
        let words: Vec<String> = clause
            .iter()
            .map(|&i| fold(&text[toks[i].start..toks[i].end]))
            .collect();
        // "literal" before a command: the command's words are typed.
        for from in 0..words.len() {
            for said in &table.literal {
                let after = from + said.len();
                let named = words[from..].starts_with(said)
                    && commands.iter().any(|e| words[after..].starts_with(&e.said));
                if named {
                    let last = &toks[clause[after - 1]];
                    let space = text[last.end..].chars().next().filter(|c| *c == ' ');
                    let to = last.end + space.map_or(0, char::len_utf8);
                    cuts.push((toks[clause[from]].start, to));
                }
            }
        }
        let left_mark = (0..at)
            .rev()
            .find(|&i| toks[i].kind != Kind::Space)
            .is_some_and(|i| toks[i].kind == Kind::Mark);
        let found = decompose(&words, &commands)
            .map(|run| (run, words.len()))
            .or_else(|| {
                let run = prefix(&words, &commands, open).filter(|_| left_mark)?;
                let used: usize = run.iter().map(|e| e.said.len()).sum();
                Some((run, used))
            });
        if let Some((run, used)) = found {
            let (first, last) = (clause[0], clause[used - 1]);
            // The mark before stays if it ends a sentence, unless the run is
            // punctuation that replaces it; the one after goes. The spaces
            // between are the commands' own.
            let mut before = first;
            while before > 0 && toks[before - 1].kind == Kind::Space {
                before -= 1;
            }
            if before > 0 && toks[before - 1].kind == Kind::Mark {
                let mark = &toks[before - 1];
                if !text[mark.start..mark.end].contains(STOPS) || is_punctuation(&run) {
                    before -= 1;
                }
            }
            let mut after = last + 1;
            while after < toks.len() && toks[after].kind == Kind::Space {
                after += 1;
            }
            // A closer keeps the model's full stop after it, unless one
            // stands before it already.
            let closer =
                run[0].glue_before && !run[run.len() - 1].glue_after && !is_punctuation(&run);
            let typed_stop = fired.last().is_some_and(|p| {
                p.text.ends_with(STOPS)
                    && text[p.span.1..toks[first].start]
                        .chars()
                        .all(|c| class(c) != Kind::Word)
            });
            let stopped = typed_stop
                || before > 0
                    && toks[before].kind != Kind::Mark
                    && toks[before - 1].kind == Kind::Mark
                    && text[toks[before - 1].start..toks[before - 1].end].contains(STOPS);
            let end = match toks.get(after) {
                Some(mark)
                    if mark.kind == Kind::Mark
                        && !(closer && !stopped && text[mark.start..mark.end].contains(STOPS)) =>
                {
                    mark.end
                }
                _ => toks[last].end,
            };
            let span = (toks[before].start, end);
            let mut done = typed(&run, table.spaces, span);
            let ends_sentence = |i: usize| text[toks[i].start..toks[i].end].contains(STOPS);
            let swallowed = toks
                .get(after)
                .is_some_and(|m| m.kind == Kind::Mark && m.end == end && ends_sentence(after));
            done.lower =
                swallowed && !done.capital && is_punctuation(&run) && !done.text.ends_with(STOPS);
            let opens = run[0].glue_after && !run[0].glue_before && !done.capital;
            let starts = (0..first)
                .rev()
                .find(|&i| toks[i].kind != Kind::Space)
                .is_none_or(|i| toks[i].kind == Kind::Mark && ends_sentence(i));
            let capped = text[toks[first].start..]
                .chars()
                .next()
                .is_some_and(char::is_uppercase);
            done.capital = done.capital || (opens && starts && capped);
            for entry in &run {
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
        return text.to_owned();
    }

    // The text between two spans, with the literal's word cut out.
    let plain = |from: usize, to: usize| -> String {
        let mut out = String::new();
        let mut at = from;
        for &(start, end) in cuts.iter().filter(|(s, e)| *s >= from && *e <= to) {
            out.push_str(&text[at..start]);
            at = end;
        }
        out.push_str(&text[at..to]);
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
        }
        if !part.trim().is_empty() {
            *join = Join::Free;
        }
        out.push_str(&part);
    };
    for command in &fired {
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
        if spaced && table.spaces && !command.glue_before && join != Join::Glued {
            out.push(' ');
        }
        out.push_str(&command.text);
        join = if command.glue_after || !table.spaces {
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
