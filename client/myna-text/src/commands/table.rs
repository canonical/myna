//! A language's spoken commands, read from its `<tag>.conf` file: sections
//! of `phrase = what is typed`, `#` comments, no language in the code. The
//! format is described in `text-snap/builtin/punctuation/README.md`.

use std::collections::BTreeSet;

/// Whether a table may be offered to users: a draft has not been read by
/// a speaker of its language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Draft,
    Reviewed,
}

/// One command: the words said, and what replaces them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    /// The phrase as folded units: words, or characters when the language
    /// has no word spaces.
    pub said: Vec<String>,
    pub text: String,
    /// `~` first: no space between the previous word and `text`.
    pub glue_before: bool,
    /// `~` last: no space between `text` and the next word.
    pub glue_after: bool,
    /// `^` last: the next word starts with a capital.
    pub capital: bool,
}

impl Entry {
    /// The phrase as spoken: its folded units joined by spaces when the
    /// language separates words, or directly when it does not.
    pub(crate) fn phrase(&self, spaces: bool) -> String {
        self.said.join(if spaces { " " } else { "" })
    }

    /// The two sides as the data file writes them, so a row can be shown and
    /// edited as text: the folded phrase and the escaped output with its
    /// markers. `entry` reads them back as this entry.
    pub(crate) fn raw(&self, spaces: bool) -> (String, String) {
        let said = self.phrase(spaces);
        let mut typed = String::new();
        for c in self.text.chars() {
            match c {
                '\n' => typed.push_str("\\n"),
                '\t' => typed.push_str("\\t"),
                '\\' | '~' | '^' => {
                    typed.push('\\');
                    typed.push(c);
                }
                c => typed.push(c),
            }
        }
        let before = if self.glue_before { "~" } else { "" };
        let after = if self.glue_after { "~" } else { "" };
        let capital = if self.capital { "^" } else { "" };
        (said, format!("{before}{typed}{after}{capital}"))
    }
}

/// The group a user's own rows go to; a step always has it on.
pub(crate) const CUSTOM: &str = "custom";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    pub name: String,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Table {
    pub status: Status,
    /// The groups on unless a step says otherwise.
    pub default: Vec<String>,
    /// Whether words are separated by spaces; if not, a phrase is a run
    /// of characters.
    pub spaces: bool,
    pub groups: Vec<Group>,
    /// The words that make the command after them a word to type.
    pub literal: Vec<Vec<String>>,
    /// What was said, and what the engine must type for it.
    pub examples: Vec<(String, String)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Error {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// Fold `word` for comparing: lowercase, with the typographic apostrophe
/// as the plain one.
pub(crate) fn fold(word: &str) -> String {
    word.to_lowercase().replace('\u{2019}', "'")
}

/// A character that belongs to no word: punctuation and symbols, except
/// the apostrophe and hyphen inside words.
pub(crate) fn is_mark(c: char) -> bool {
    use unicode_categories::UnicodeCategories;
    !matches!(c, '\'' | '\u{2019}' | '-') && (c.is_punctuation() || c.is_symbol())
}

/// The units of `phrase`: its words, or its characters without spaces.
pub(crate) fn units(phrase: &str, spaces: bool) -> Vec<String> {
    if spaces {
        phrase.split_whitespace().map(fold).collect()
    } else {
        phrase
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| fold(&c.to_string()))
            .collect()
    }
}

fn fail<T>(line: usize, message: impl Into<String>) -> Result<T, Error> {
    Err(Error {
        line,
        message: message.into(),
    })
}

/// `\n`, `\t`, `\\`, `\~`, `\^`, `\uXXXX`: each as the character and
/// whether it was escaped, so `\~` is a tilde and not a marker.
fn unescape(value: &str, line: usize) -> Result<Vec<(char, bool)>, Error> {
    let mut out = Vec::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push((c, false));
            continue;
        }
        let escaped = match chars.next() {
            Some('n') => '\n',
            Some('t') => '\t',
            Some(c @ ('\\' | '~' | '^' | '#' | '=')) => c,
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                let code = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
                match code {
                    Some(c) if hex.len() == 4 => c,
                    _ => return fail(line, format!("bad \\u escape {hex:?}")),
                }
            }
            other => return fail(line, format!("unknown escape \\{}", other.unwrap_or(' '))),
        };
        out.push((escaped, true));
    }
    Ok(out)
}

fn entry(said: &str, value: &str, spaces: bool, line: usize) -> Result<Entry, Error> {
    let mut chars = unescape(value, line)?;
    let marker =
        |chars: &[(char, bool)], at: usize, wanted: char| chars.get(at) == Some(&(wanted, false));
    let capital = chars.last() == Some(&('^', false));
    if capital {
        chars.pop();
    }
    let glue_after = chars.last() == Some(&('~', false));
    if glue_after {
        chars.pop();
    }
    let glue_before = marker(&chars, 0, '~');
    if glue_before {
        chars.remove(0);
    }
    let text: String = chars.into_iter().map(|(c, _)| c).collect();
    if text.is_empty() {
        return fail(line, "nothing to type");
    }
    let said = units(said, spaces);
    if said.is_empty() {
        return fail(line, "nothing to say");
    }
    Ok(Entry {
        said,
        text,
        glue_before,
        glue_after,
        capital,
    })
}

/// Cut a trailing ` # comment`.
fn uncomment(value: &str) -> &str {
    let at = value.find(" #").or_else(|| value.find("\t#"));
    at.and_then(|at| value.get(..at)).unwrap_or(value).trim()
}

fn parse_section_header(
    rest: &str,
    line: usize,
    table: &mut Table,
    section: &mut String,
) -> Result<(), Error> {
    let Some((name, _)) = rest.split_once(']') else {
        return fail(line, "a section needs a closing ]");
    };
    name.trim().clone_into(section);
    if section.is_empty() {
        return fail(line, "a section needs a name");
    }
    if !matches!(section.as_str(), "meta" | "literal" | "examples")
        && !table.groups.iter().any(|g| g.name == *section)
    {
        table.groups.push(Group {
            name: section.clone(),
            entries: Vec::new(),
        });
    }
    Ok(())
}

fn parse_meta_setting(
    key: &str,
    value: &str,
    line: usize,
    table: &mut Table,
    status: &mut Option<Status>,
) -> Result<(), Error> {
    let value = uncomment(value);
    match key {
        "default" => {
            table.default = value.split_whitespace().map(str::to_owned).collect();
        }
        "status" => {
            *status = Some(match value {
                "draft" => Status::Draft,
                "reviewed" => Status::Reviewed,
                _ => return fail(line, "status is draft or reviewed"),
            });
        }
        "spaces" => {
            table.spaces = match value {
                "yes" => true,
                "no" => false,
                _ => return fail(line, "spaces is yes or no"),
            };
        }
        other => return fail(line, format!("unknown setting {other}")),
    }
    Ok(())
}

fn finalize_table(
    table: &mut Table,
    status: Option<Status>,
    pending: Vec<(usize, usize, String, String)>,
    literal: Vec<(usize, String)>,
) -> Result<(), Error> {
    let Some(status) = status else {
        return fail(1, "[meta] needs a status");
    };
    table.status = status;
    let mut seen = BTreeSet::new();
    for (line, at, said, value) in pending {
        let entry = entry(&said, &value, table.spaces, line)?;
        if !seen.insert(entry.said.clone()) {
            return fail(line, format!("{said:?} is said twice"));
        }
        if let Some(group) = table.groups.get_mut(at) {
            group.entries.push(entry);
        }
    }
    for (line, phrase) in literal {
        let said = units(&phrase, table.spaces);
        if said.is_empty() {
            return fail(line, "nothing to say");
        }
        table.literal.push(said);
    }
    for name in &table.default {
        if !table.groups.iter().any(|g| &g.name == name) {
            return fail(1, format!("default names no group {name}"));
        }
    }
    Ok(())
}

pub(crate) fn parse(source: &str) -> Result<Table, Error> {
    let mut table = Table {
        status: Status::Draft,
        default: Vec::new(),
        spaces: true,
        groups: Vec::new(),
        literal: Vec::new(),
        examples: Vec::new(),
    };
    let (mut status, mut section) = (None, String::new());
    // The entries wait as text until `spaces` is known, wherever [meta] is.
    let mut pending: Vec<(usize, usize, String, String)> = Vec::new();
    let mut literal: Vec<(usize, String)> = Vec::new();
    for (number, raw) in source.lines().enumerate() {
        let line = number + 1;
        let text = raw.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        if let Some(rest) = text.strip_prefix('[') {
            parse_section_header(rest, line, &mut table, &mut section)?;
            continue;
        }
        match section.as_str() {
            "" => return fail(line, "a line needs a [section] first"),
            "literal" => literal.push((line, uncomment(text).to_owned())),
            _ => {
                let Some((key, value)) = text.split_once('=') else {
                    return fail(line, "expected `phrase = typed text`");
                };
                let (key, value) = (key.trim(), value.trim());
                if key.is_empty() {
                    return fail(line, "nothing before =");
                }
                match section.as_str() {
                    "meta" => parse_meta_setting(key, value, line, &mut table, &mut status)?,
                    "examples" => {
                        let said: String =
                            unescape(key, line)?.into_iter().map(|(c, _)| c).collect();
                        let typed: String =
                            unescape(value, line)?.into_iter().map(|(c, _)| c).collect();
                        table.examples.push((said, typed));
                    }
                    group => {
                        let at = table
                            .groups
                            .iter()
                            .position(|g| g.name == group)
                            .unwrap_or(0);
                        pending.push((line, at, key.to_owned(), value.to_owned()));
                    }
                }
            }
        }
    }
    finalize_table(&mut table, status, pending, literal)?;
    Ok(table)
}

impl Table {
    /// Lay the user's changes over the shipped rows: a phrase taken away is
    /// gone from every group, a changed one replaces the shipped row in its
    /// group, a new one joins [`CUSTOM`] unless it names a group of this
    /// table. Nothing is changed if a row does not read.
    pub(crate) fn apply_diff(&mut self, diff: &myna_graphs::table_diff::Diff) -> Result<(), Error> {
        let mut table = self.clone();
        let take_away = |table: &mut Table, said: &[String]| {
            for group in &mut table.groups {
                group.entries.retain(|e| e.said != said);
            }
        };
        for key in &diff.removed {
            let said = units(key, table.spaces);
            take_away(&mut table, &said);
        }
        for (number, row) in diff.rows.iter().enumerate() {
            let made = entry(&row.key, &row.value, table.spaces, number + 1)?;
            take_away(&mut table, &made.said);
            let named = table.groups.iter().position(|g| g.name == row.group);
            let at = if let Some(at) = named {
                at
            } else if let Some(at) = table.groups.iter().position(|g| g.name == CUSTOM) {
                at
            } else {
                table.groups.push(Group {
                    name: CUSTOM.into(),
                    entries: Vec::new(),
                });
                table.groups.len() - 1
            };
            if let Some(group) = table.groups.get_mut(at) {
                group.entries.push(made);
            }
        }
        *self = table;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "\
# A table.
[meta]
default = layout quotes   # on at first
status  = reviewed

[layout]
new line  = ~\\n~
Newline   = ~\\n~
new paragraph = ~\\n\\n~^

[quotes]
open quote = “~
close quote = ~”
hash = #

[literal]
literal   # types the word

[examples]
a, new line, b. = a\\nb.
";

    #[test]
    fn a_file_reads_as_groups_of_phrases_with_glue_and_capitals() {
        let table = parse(GOOD).unwrap();
        assert_eq!(table.status, Status::Reviewed);
        assert_eq!(table.default, ["layout", "quotes"]);
        assert!(table.spaces);
        let names: Vec<&str> = table.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["layout", "quotes"]);
        let layout = &table.groups[0].entries;
        assert_eq!(layout[1].said, ["newline"]);
        let paragraph = &layout[2];
        assert_eq!(paragraph.text, "\n\n");
        assert!(paragraph.glue_before && paragraph.glue_after && paragraph.capital);
        let open = &table.groups[1].entries[0];
        assert_eq!((open.glue_before, open.glue_after), (false, true));
        assert_eq!(table.groups[1].entries[2].text, "#");
        assert_eq!(table.literal, [["literal"]]);
        assert_eq!(table.examples, [("a, new line, b.".into(), "a\nb.".into())]);
    }

    #[test]
    fn a_mistake_names_its_line() {
        for (source, line) in [
            ("[meta]\nstatus = reviewed\nwhat\n", 3),
            ("x = y\n", 1),
            ("[meta]\nstatus = maybe\n", 2),
            ("[meta]\nstatus = draft\nfoo = 1\n", 3),
            ("[meta]\nstatus = draft\n[a]\nb = \\q\n", 4),
            ("[meta]\nstatus = draft\n[a]\nb = ~\n", 4),
            ("[meta]\nstatus = draft\n[a]\nb = c\n[d]\nB = c\n", 6),
            ("[meta]\nstatus = draft\ndefault = nope\n", 1),
            ("[a]\nb = c\n", 1),
        ] {
            let error = parse(source).unwrap_err();
            assert_eq!(error.line, line, "{source:?}: {error}");
        }
    }

    #[test]
    fn a_language_without_word_spaces_says_its_phrases_in_characters() {
        let table = parse("[meta]\nstatus = draft\nspaces = no\n[l]\n换 行 = ~\\n~\n").unwrap();
        assert!(!table.spaces);
        assert_eq!(table.groups[0].entries[0].said, ["换", "行"]);
    }

    #[test]
    fn an_escaped_marker_is_the_character() {
        let table = parse("[meta]\nstatus = draft\n[a]\ntilde = \\~\\~\n").unwrap();
        let entry = &table.groups[0].entries[0];
        assert_eq!(entry.text, "~~");
        assert!(!entry.glue_before && !entry.glue_after);
    }

    #[test]
    fn a_row_shown_as_text_reads_back_as_the_same_entry() {
        let table = parse(GOOD).unwrap();
        for group in &table.groups {
            for e in &group.entries {
                let (said, typed) = e.raw(true);
                assert_eq!(
                    &entry(&said, &typed, true, 1).unwrap(),
                    e,
                    "{said} = {typed}"
                );
            }
        }
        let odd = entry("odd", "\\~a\\\\b\\^~", true, 1).unwrap();
        let (said, typed) = odd.raw(true);
        assert_eq!(entry(&said, &typed, true, 1).unwrap(), odd);
    }

    #[test]
    fn the_users_difference_goes_over_the_shipped_rows() {
        use myna_graphs::table_diff::parse as diff;
        let mut table = parse(GOOD).unwrap();
        let text = "-open quote\nsmiley = 🙂\nbad group = x\n[layout]\nnewline = ~\\n~\n";
        table.apply_diff(&diff(text).unwrap()).unwrap();
        let rows = |name: &str| -> Vec<String> {
            let group = table.groups.iter().find(|g| g.name == name).unwrap();
            group.entries.iter().map(|e| e.said.join(" ")).collect()
        };
        assert_eq!(rows("layout"), ["new line", "new paragraph", "newline"]);
        assert_eq!(rows("quotes"), ["close quote", "hash"]);
        assert_eq!(rows(CUSTOM), ["smiley", "bad group"]);
        let layout = &table.groups[0].entries;
        assert!(!layout[2].capital);
        let before = table.clone();
        assert!(table.apply_diff(&diff("x = \\q\n").unwrap()).is_err());
        assert_eq!(table, before);
    }
}
