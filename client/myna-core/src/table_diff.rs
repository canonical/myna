//! A table the user edited, kept as the difference from the rows the
//! provider ships, so a shipped fix still reaches every row the user never
//! touched. The text is the command-file format: `key = value` lines, an
//! optional `[group]` header (a changed shipped row keeps its group; a row
//! of the user's own has none), `-key` for a shipped row taken away, `#`
//! comments. Cells are single lines and raw: this module never unescapes.

use crate::step_options::TableRow;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffRow {
    pub group: String,
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    pub rows: Vec<DiffRow>,
    /// Keys of shipped rows taken away.
    pub removed: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Error {
    pub line: usize,
    pub message: &'static str,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// How rows are matched: case and spacing do not tell two phrases apart.
pub fn norm(key: &str) -> String {
    let words: Vec<String> = key.split_whitespace().map(str::to_lowercase).collect();
    words.join(" ")
}

pub fn parse(text: &str) -> Result<Diff, Error> {
    let mut diff = Diff::default();
    let mut group = String::new();
    for (number, raw) in text.lines().enumerate() {
        let (line, fail) = (raw.trim(), |message| Error {
            line: number + 1,
            message,
        });
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let name = rest
                .strip_suffix(']')
                .ok_or_else(|| fail("a group needs a closing ]"))?;
            name.trim().clone_into(&mut group);
            continue;
        }
        if let Some(key) = line.strip_prefix('-') {
            let key = key.trim();
            if key.is_empty() || key.contains('=') {
                return Err(fail("nothing to take away"));
            }
            if !diff.removed.iter().any(|k| norm(k) == norm(key)) {
                diff.removed.push(key.to_owned());
            }
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| fail("expected `key = value`"))?;
        let key = key.trim();
        if key.is_empty() {
            return Err(fail("nothing before ="));
        }
        if diff.rows.iter().any(|r| norm(&r.key) == norm(key)) {
            return Err(fail("a row twice"));
        }
        diff.rows.push(DiffRow {
            group: group.clone(),
            key: key.to_owned(),
            value: value.trim().to_owned(),
        });
    }
    Ok(diff)
}

impl Diff {
    /// Canonical text: removals, the user's own rows, then each group's.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for key in &self.removed {
            out.push_str(&format!("-{key}\n"));
        }
        let mut groups: Vec<&str> = Vec::new();
        for row in &self.rows {
            if !groups.contains(&row.group.as_str()) {
                groups.push(&row.group);
            }
        }
        groups.sort_by_key(|g| !g.is_empty());
        for group in groups {
            if !group.is_empty() {
                out.push_str(&format!("[{group}]\n"));
            }
            for row in self.rows.iter().filter(|r| r.group == group) {
                out.push_str(&format!("{} = {}\n", row.key, row.value));
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.removed.is_empty()
    }

    fn shipped_cells<'a>(shipped: &'a [TableRow], key: &str) -> Option<&'a TableRow> {
        shipped
            .iter()
            .find(|r| r.cells.first().is_some_and(|c| norm(c) == norm(key)))
    }

    fn forget(&mut self, key: &str) {
        self.rows.retain(|r| norm(&r.key) != norm(key));
        self.removed.retain(|k| norm(k) != norm(key));
    }

    /// Make the row `key` say `value`. A shipped row set back to its shipped
    /// value is no difference at all.
    pub fn set(&mut self, shipped: &[TableRow], key: &str, value: &str) {
        let (key, value) = (key.trim(), value.trim());
        let was = Self::shipped_cells(shipped, key);
        let mut group = was.map(|r| r.group.clone()).unwrap_or_default();
        if let Some(row) = self.rows.iter().find(|r| norm(&r.key) == norm(key)) {
            group.clone_from(&row.group);
        }
        let same = was.is_some_and(|r| {
            r.cells
                .get(1..)
                .is_some_and(|rest| rest.join("\t") == value)
        });
        let at = self.rows.iter().position(|r| norm(&r.key) == norm(key));
        self.removed.retain(|k| norm(k) != norm(key));
        match (same, at) {
            (true, Some(at)) => {
                self.rows.remove(at);
            }
            (true, None) => {}
            (false, Some(at)) => {
                if let Some(row) = self.rows.get_mut(at) {
                    row.key = key.to_owned();
                    row.value = value.to_owned();
                }
            }
            (false, None) => self.rows.push(DiffRow {
                group,
                key: key.to_owned(),
                value: value.to_owned(),
            }),
        }
    }

    /// Delete a row: a shipped one is taken away, one of the user's is gone.
    pub fn delete(&mut self, shipped: &[TableRow], key: &str) {
        self.forget(key);
        if let Some(key_cell) = Self::shipped_cells(shipped, key).and_then(|r| r.cells.first()) {
            self.removed.push(key_cell.clone());
        }
    }

    /// Put a row back as shipped, or drop one of the user's own.
    pub fn reset(&mut self, key: &str) {
        self.forget(key);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Shipped,
    /// A shipped row the user changed; the shipped value.
    Changed(String),
    Yours,
    /// A shipped row taken away, kept to be restored.
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub group: String,
    pub key: String,
    pub value: String,
    pub state: State,
}

/// The rows the page lists: the shipped ones as they stand, then the user's.
pub fn shown(shipped: &[TableRow], diff: &Diff) -> Vec<Shown> {
    let mut out = Vec::new();
    for row in shipped {
        let (Some(key), value) = (
            row.cells.first(),
            row.cells
                .get(1..)
                .map(|rest| rest.join("\t"))
                .unwrap_or_default(),
        ) else {
            continue;
        };
        let state = |key: &str, value: String| {
            if diff.removed.iter().any(|k| norm(k) == norm(key)) {
                return (value, State::Removed);
            }
            match diff.rows.iter().find(|r| norm(&r.key) == norm(key)) {
                Some(r) => (r.value.clone(), State::Changed(value)),
                None => (value, State::Shipped),
            }
        };
        let (value, state) = state(key, value);
        out.push(Shown {
            group: row.group.clone(),
            key: key.clone(),
            value,
            state,
        });
    }
    for row in &diff.rows {
        if Diff::shipped_cells(shipped, &row.key).is_none() {
            out.push(Shown {
                group: row.group.clone(),
                key: row.key.clone(),
                value: row.value.clone(),
                state: State::Yours,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped() -> Vec<TableRow> {
        let row = |g: &str, k: &str, v: &str| TableRow {
            group: g.into(),
            cells: vec![k.into(), v.into()],
        };
        vec![
            row("layout", "new line", "~\\n~^"),
            row("layout", "new paragraph", "~\\n\\n~^"),
            row("quotes", "end quote", "~”"),
        ]
    }

    #[test]
    fn text_reads_back_as_it_was_rendered() {
        let text = "-end quote\nsmiley = 🙂\n[layout]\nnew line = ~\\n~\n# note\n";
        let diff = parse(text).unwrap();
        assert_eq!(diff.removed, ["end quote"]);
        assert_eq!(diff.rows[1].group, "layout");
        assert_eq!(parse(&diff.render()).unwrap(), diff);
        assert_eq!(
            diff.render(),
            "-end quote\nsmiley = 🙂\n[layout]\nnew line = ~\\n~\n"
        );
        assert_eq!(parse("").unwrap(), Diff::default());
    }

    #[test]
    fn a_mistake_names_its_line() {
        for (text, line) in [
            ("a = b\nwhat\n", 2),
            ("= x\n", 1),
            ("[open\n", 1),
            ("a = 1\nA = 2\n", 2),
            ("-\n", 1),
        ] {
            assert_eq!(parse(text).unwrap_err().line, line, "{text:?}");
        }
    }

    #[test]
    fn a_changed_row_keeps_its_group_and_setting_it_back_leaves_no_trace() {
        let ship = shipped();
        let mut diff = Diff::default();
        diff.set(&ship, "New  Line", "~\\n~");
        assert_eq!(
            diff.rows,
            [DiffRow {
                group: "layout".into(),
                key: "New  Line".into(),
                value: "~\\n~".into()
            }]
        );
        let rows = shown(&ship, &diff);
        assert_eq!(rows[0].state, State::Changed("~\\n~^".into()));
        assert_eq!(rows[0].value, "~\\n~");
        diff.set(&ship, "new line", "~\\n~^");
        assert!(diff.is_empty());
    }

    #[test]
    fn deleting_a_shipped_row_hides_it_and_restoring_brings_it_back() {
        let ship = shipped();
        let mut diff = Diff::default();
        diff.set(&ship, "end quote", "x");
        diff.delete(&ship, "end quote");
        assert_eq!(diff.removed, ["end quote"]);
        assert!(diff.rows.is_empty());
        assert_eq!(shown(&ship, &diff)[2].state, State::Removed);
        diff.reset("end quote");
        assert_eq!(shown(&ship, &diff)[2].state, State::Shipped);
    }

    #[test]
    fn the_users_own_rows_follow_the_shipped_ones_and_vanish_when_deleted() {
        let ship = shipped();
        let mut diff = Diff::default();
        diff.set(&ship, "smiley", "🙂");
        let rows = shown(&ship, &diff);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[3].state, State::Yours);
        diff.delete(&ship, "smiley");
        assert!(diff.is_empty());
    }

    #[test]
    fn a_mistake_reads_as_its_line_and_words() {
        let error = parse("a = b\nno equals sign").unwrap_err();
        assert_eq!(error.to_string(), format!("line 2: {}", error.message));
        assert!(error.to_string().starts_with("line 2: "));
    }

    #[test]
    fn taking_a_row_away_twice_is_once_however_it_is_spaced_or_cased() {
        let diff = parse("-New  Line\n-new line").unwrap();
        assert_eq!(diff.removed, ["New  Line"]);
    }

    #[test]
    fn a_diff_is_empty_only_with_neither_rows_nor_removals() {
        assert!(Diff::default().is_empty());
        let row = DiffRow {
            group: String::new(),
            key: "a".into(),
            value: "b".into(),
        };
        let rows = Diff {
            rows: vec![row],
            removed: vec![],
        };
        assert!(!rows.is_empty());
        let removed = Diff {
            rows: vec![],
            removed: vec!["x".into()],
        };
        assert!(!removed.is_empty());
    }

    #[test]
    fn setting_a_row_brings_back_only_that_row() {
        let mut diff = Diff {
            rows: vec![],
            removed: vec!["End Quote".into(), "new paragraph".into()],
        };
        diff.set(&shipped(), "end quote", "~x");
        assert_eq!(diff.removed, ["new paragraph"]);
        assert_eq!(diff.rows.len(), 1);
    }
}
