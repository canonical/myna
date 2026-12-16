//! What a command types, as the data file writes it (`~\n~^`) and as a
//! person reads it. A column declares `"format": "command_output"` and
//! Settings shows its cells as parts: text, a new line, a paragraph, a
//! tab, the glue to the neighbouring word and the capital after. Only the
//! cell's own text changes shape; what is stored is the data file's.
//!
//! Escapes: `\n`, `\t`, `\\`, `\~`, `\^`, `\#`, `\=`, `\uXXXX`. A `~` first
//! or last and a `^` last are marks; anywhere else they are text.

/// The format name a column gives to be shown in parts.
pub const FORMAT: &str = "command_output";

const NEW_LINE: char = '\u{23ce}';
const PARAGRAPH: char = '\u{b6}';
const TAB: char = '\u{21e5}';
const BEFORE: char = '\u{21e0}';
const AFTER: char = '\u{21e2}';
const CAPITAL: char = '\u{21e7}';

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    NewLine,
    Paragraph,
    Tab,
    /// `~` first: no space before this.
    JoinPrevious,
    /// `~` last: no space after this.
    JoinNext,
    /// `^` last: the next word starts with a capital.
    Capitalise,
}

/// The parts of `raw`, or `None` when it is not a valid escaped text.
pub fn parse_raw(raw: &str) -> Option<Vec<Part>> {
    let mut chars: Vec<(char, bool)> = Vec::new();
    let mut it = raw.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            chars.push((c, false));
            continue;
        }
        let escaped = match it.next()? {
            'n' => '\n',
            't' => '\t',
            c @ ('\\' | '~' | '^' | '#' | '=') => c,
            'u' => {
                let hex: String = it.by_ref().take(4).collect();
                if hex.len() != 4 {
                    return None;
                }
                char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?
            }
            _ => return None,
        };
        chars.push((escaped, true));
    }
    let capital = chars.last() == Some(&('^', false));
    if capital {
        chars.pop();
    }
    let join_next = chars.last() == Some(&('~', false));
    if join_next {
        chars.pop();
    }
    let join_previous = chars.first() == Some(&('~', false));
    if join_previous {
        chars.remove(0);
    }
    let mut parts = Vec::new();
    if join_previous {
        parts.push(Part::JoinPrevious);
    }
    let mut at = 0;
    while let Some(&(c, _)) = chars.get(at) {
        let next_is_line = chars.get(at + 1).map(|n| n.0) == Some('\n');
        match c {
            '\n' if next_is_line => {
                parts.push(Part::Paragraph);
                at += 1;
            }
            '\n' => parts.push(Part::NewLine),
            '\t' => parts.push(Part::Tab),
            c => match parts.last_mut() {
                Some(Part::Text(text)) => text.push(c),
                _ => parts.push(Part::Text(c.to_string())),
            },
        }
        at += 1;
    }
    if join_next {
        parts.push(Part::JoinNext);
    }
    if capital {
        parts.push(Part::Capitalise);
    }
    Some(parts)
}

/// `parts` as the data file writes them.
pub fn to_raw(parts: &[Part]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Text(text) => {
                for c in text.chars() {
                    match c {
                        '\\' | '~' | '^' => {
                            out.push('\\');
                            out.push(c);
                        }
                        c if c.is_control() => {
                            let _written = write!(out, "\\u{:04x}", u32::from(c));
                        }
                        c => out.push(c),
                    }
                }
            }
            Part::NewLine => out.push_str("\\n"),
            Part::Paragraph => out.push_str("\\n\\n"),
            Part::Tab => out.push_str("\\t"),
            Part::JoinPrevious | Part::JoinNext => out.push('~'),
            Part::Capitalise => out.push('^'),
        }
    }
    out
}

/// `parts` as one line of text an entry can hold: a glyph for each part
/// that is not text.
pub fn to_readable(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => text.clone(),
            Part::NewLine => NEW_LINE.to_string(),
            Part::Paragraph => PARAGRAPH.to_string(),
            Part::Tab => TAB.to_string(),
            Part::JoinPrevious => BEFORE.to_string(),
            Part::JoinNext => AFTER.to_string(),
            Part::Capitalise => CAPITAL.to_string(),
        })
        .collect()
}

/// The parts of a line that `to_readable` wrote, or that a person typed
/// with the same glyphs. The glyph for joining to the previous word first,
/// the one for joining to the next word and the capital's last are marks,
/// anywhere else they are text.
pub fn parse_readable(line: &str) -> Vec<Part> {
    let mut chars: Vec<char> = line.chars().collect();
    let capital = chars.last() == Some(&CAPITAL);
    if capital {
        chars.pop();
    }
    let join_next = chars.last() == Some(&AFTER);
    if join_next {
        chars.pop();
    }
    let join_previous = chars.first() == Some(&BEFORE);
    if join_previous {
        chars.remove(0);
    }
    let mut parts = Vec::new();
    if join_previous {
        parts.push(Part::JoinPrevious);
    }
    for c in chars {
        let part = match c {
            NEW_LINE => Part::NewLine,
            PARAGRAPH => Part::Paragraph,
            TAB => Part::Tab,
            c => match parts.last_mut() {
                Some(Part::Text(text)) => {
                    text.push(c);
                    continue;
                }
                _ => Part::Text(c.to_string()),
            },
        };
        parts.push(part);
    }
    if join_next {
        parts.push(Part::JoinNext);
    }
    if capital {
        parts.push(Part::Capitalise);
    }
    parts
}

/// The three things a command's output says about its neighbours, apart
/// from the text it types.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// No space before what is typed.
    pub before: bool,
    /// No space after it.
    pub after: bool,
    /// The next word starts with a capital.
    pub capital: bool,
}

impl Marks {
    fn parts(self) -> (Option<Part>, Option<Part>, Option<Part>) {
        (
            self.before.then_some(Part::JoinPrevious),
            self.after.then_some(Part::JoinNext),
            self.capital.then_some(Part::Capitalise),
        )
    }
}

/// A readable line as its marks and the line without them.
pub fn split_marks(line: &str) -> (Marks, String) {
    let parts = parse_readable(line);
    let has = |mark: Part| parts.contains(&mark);
    let marks = Marks {
        before: has(Part::JoinPrevious),
        after: has(Part::JoinNext),
        capital: has(Part::Capitalise),
    };
    let body: Vec<Part> = parts
        .into_iter()
        .filter(|p| !matches!(p, Part::JoinPrevious | Part::JoinNext | Part::Capitalise))
        .collect();
    (marks, to_readable(&body))
}

/// The readable line of `body` (marks in it are dropped) with `marks`.
pub fn join_marks(marks: Marks, body: &str) -> String {
    let mut parts = parse_readable(&split_marks(body).1);
    let (before, after, capital) = marks.parts();
    parts.splice(0..0, before);
    parts.extend(after);
    parts.extend(capital);
    to_readable(&parts)
}

/// `raw` readably, but only when `from_readable` gives back exactly `raw`;
/// a text that would not survive is left for the person to edit as written.
pub fn readable(raw: &str) -> Option<String> {
    let shown = to_readable(&parse_raw(raw)?);
    (from_readable(&shown) == raw).then_some(shown)
}

/// What a person typed in readable form, as the data file writes it.
pub fn from_readable(line: &str) -> String {
    to_raw(&parse_readable(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_layout_commands_read_as_parts_not_escapes() {
        assert_eq!(
            readable("~\\n~^").as_deref(),
            Some("\u{21e0}\u{23ce}\u{21e2}\u{21e7}")
        );
        assert_eq!(
            readable("~\\n\\n~^").as_deref(),
            Some("\u{21e0}\u{b6}\u{21e2}\u{21e7}")
        );
        assert_eq!(readable("\u{201c}~").as_deref(), Some("\u{201c}\u{21e2}"));
        assert_eq!(readable("~.^").as_deref(), Some("\u{21e0}.\u{21e7}"));
    }

    #[test]
    fn parts_name_what_each_mark_does() {
        assert_eq!(
            parse_raw("~\\n\\n\\n~^"),
            Some(vec![
                Part::JoinPrevious,
                Part::Paragraph,
                Part::NewLine,
                Part::JoinNext,
                Part::Capitalise
            ])
        );
        assert_eq!(parse_raw("a\\~b"), Some(vec![Part::Text("a~b".into())]));
    }

    #[test]
    fn what_is_shown_goes_back_exactly_as_written() {
        for raw in [
            "~\\n~^",
            "~\\n\\n~^",
            "\u{201c}~",
            "~\u{201d}",
            "(~",
            "~)",
            "~;",
            "~,",
            "~.^",
            "\\t",
            "a\\\\b",
            "a\\~b",
            "x\\^y",
            "\\n\\n\\n",
            "plain",
            "~",
            "^",
            "~^",
        ] {
            let shown = readable(raw).unwrap_or_else(|| panic!("{raw:?} is shown"));
            assert_eq!(from_readable(&shown), raw, "{raw:?} through {shown:?}");
        }
    }

    #[test]
    fn a_text_that_would_not_survive_is_left_as_written() {
        for raw in [
            "\\u0041",
            "\\u23ce",
            "x\u{23ce}",
            "a~b",
            "a^b",
            "\\q",
            "\\u00",
            "x\\",
            "\\#",
        ] {
            assert_eq!(readable(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn marks_come_apart_from_the_line_and_go_back_in_their_place() {
        let (b, a, c) = ('\u{21e0}', '\u{21e2}', '\u{21e7}');
        let line = format!("{b}\u{23ce}{a}{c}");
        let (marks, body) = split_marks(&line);
        assert_eq!(
            marks,
            Marks {
                before: true,
                after: true,
                capital: true
            }
        );
        assert_eq!(body, "\u{23ce}");
        assert_eq!(join_marks(marks, &body), line);
        assert_eq!(join_marks(Marks::default(), &line), "\u{23ce}");
        let after = Marks {
            after: true,
            ..Marks::default()
        };
        assert_eq!(join_marks(after, "x"), format!("x{a}"));
        assert_eq!(join_marks(after, ""), a.to_string());
        assert_eq!(from_readable(&join_marks(after, "\u{201c}")), "\u{201c}~");
    }

    #[test]
    fn what_a_person_types_with_the_glyphs_is_written_with_escapes() {
        assert_eq!(from_readable("\u{23ce}\u{23ce}"), "\\n\\n");
        assert_eq!(from_readable("a\\b~c"), "a\\\\b\\~c");
        assert_eq!(from_readable("\u{21e0}hi\u{21e2}\u{21e7}"), "~hi~^");
        assert_eq!(from_readable("a\u{21e0}b"), "a\u{21e0}b");
        assert_eq!(from_readable(""), "");
    }

    #[test]
    fn unicode_escapes_are_read_and_written_back() {
        assert_eq!(
            parse_raw("a\\u00e9"),
            Some(vec![Part::Text("a\u{e9}".into())])
        );
        assert_eq!(parse_raw("\\u00e"), None, "too short");
        assert_eq!(parse_raw("\\uzzzz"), None);
        assert_eq!(
            to_raw(&[Part::Text("a\u{7}b".into())]),
            "a\\u0007b",
            "a control character is spelled out"
        );
        assert_eq!(
            parse_raw(&to_raw(&[Part::Text("a\u{7}b".into())])),
            Some(vec![Part::Text("a\u{7}b".into())])
        );
    }

    #[test]
    fn typed_letters_make_one_text_part() {
        assert_eq!(parse_readable("abc"), vec![Part::Text("abc".into())]);
    }
}
