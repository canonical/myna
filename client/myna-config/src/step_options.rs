//! A step's settings page without its widgets: what each row shows, and
//! every change a row can make, as edits of the step's `params`. The page
//! (`step_options_ui`) draws a [`Page`] and sends back a [`Change`]; nothing
//! here names a step or knows GTK. The schema is the provider's
//! (`myna_graphs::step_options`), read as `tasks` are.
//!
//! The state of an option is "as shipped" or "Changed": a value equal to the
//! default is never stored, so a step Settings never opened has no params.

use std::collections::BTreeMap;

use myna_graphs::step_options::{self as schema, Invalid, Kind, OptionSpec};
use myna_graphs::table_diff::{self, Diff, State};
use myna_graphs::text_wire::Task;

/// More options than this and the page offers a search.
pub const SEARCH_PAST: usize = 8;

type Values = BTreeMap<String, String>;

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub title: String,
    pub description: String,
    pub example: Option<(String, String)>,
    pub searchable: bool,
    pub rows: Vec<Row>,
    /// Whether "Reset all" has anything to do.
    pub changed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub title: String,
    pub help: String,
    /// "Changed", in words, with its own Reset.
    pub changed: bool,
    /// Why the stored value is refused, if it is.
    pub error: Option<String>,
    /// A way to the Plugins page, where more of what this chooses between
    /// can be installed.
    pub plugins: bool,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Switch(bool),
    Choice {
        choices: Vec<(String, String)>,
        selected: usize,
    },
    Set(Vec<SetItem>),
    /// Host-registered value editor, not a provider-supplied executable.
    Custom {
        widget: String,
        value: String,
    },
    Text {
        text: String,
        multiline: bool,
    },
    Number {
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        digits: u32,
        unit: String,
    },
    Secret {
        is_set: bool,
    },
    Table(TableBody),
    Group {
        collapsed: bool,
        rows: Vec<Row>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SetItem {
    pub value: String,
    pub label: String,
    pub help: String,
    pub on: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableBody {
    pub columns: Vec<ColumnView>,
    pub rows: Vec<TableRowView>,
    /// A row the user may add; the shipped rows the table starts from are
    /// for this language.
    pub language: String,
    /// The button that adds a row, as the schema words it.
    pub add_label: String,
    /// The groups the rows are listed under, in the order they first
    /// appear; empty for a table whose rows are not in groups.
    pub groups: Vec<GroupView>,
}

/// A heading in a table of rows in groups.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupView {
    /// The group's name as the rows carry it; empty for the user's own.
    pub name: String,
    pub label: String,
    /// Whether the step listens for this group; the user's own always do.
    pub on: bool,
}

/// A column of a table: what its cells are and how they read.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnView {
    pub key: String,
    pub label: String,
    pub kind: Kind,
    /// Whether its cells are shown as the parts of a command's output.
    pub command_output: bool,
    /// `(value, label)` of a choice column.
    pub choices: Vec<(String, String)>,
    pub default: String,
}

impl TableBody {
    /// Whether a table this long offers its own filter.
    pub fn searchable(&self) -> bool {
        self.rows.len() > SEARCH_PAST
    }

    /// A row's value as stored, from its cells after the key: trailing cells
    /// at their column's default are left off.
    pub fn value(&self, rest: &[String]) -> String {
        let mut cells: Vec<&str> = rest.iter().map(String::as_str).collect();
        while let Some(last) = cells.last() {
            let default = self.columns.get(cells.len()).map(|c| c.default.as_str());
            if default == Some(*last) || (default.is_none() && last.is_empty()) {
                cells.pop();
            } else {
                break;
            }
        }
        cells.join("\t")
    }
}

/// How a part of a command's output that is not text reads: the glyph on
/// its chip and the name it has as a tooltip and for assistive
/// technology.
pub fn part_chip(part: &myna_graphs::command_output::Part) -> Option<(String, String)> {
    use gettextrs::gettext;
    use myna_graphs::command_output::Part;
    Some(match part {
        Part::Text(_) => return None,
        // TRANSLATORS: a chip standing for a line break a command types.
        Part::NewLine => ("\u{23ce}".to_owned(), gettext("New line")),
        // TRANSLATORS: the name of a chip for a blank line between paragraphs.
        Part::Paragraph => ("\u{b6}".to_owned(), gettext("New paragraph")),
        Part::Tab => ("\u{21e5}".to_owned(), gettext("Tab")),
        // TRANSLATORS: a chip: what a command types has no space before it.
        Part::JoinPrevious => ("\u{21e0}".to_owned(), gettext("No space before")),
        // TRANSLATORS: a chip: what a command types has no space after it.
        Part::JoinNext => ("\u{21e2}".to_owned(), gettext("No space after")),
        // TRANSLATORS: a chip: the word after a command starts with a capital.
        Part::Capitalise => (gettext("Aa"), gettext("Capitalise next word")),
    })
}

/// What a command's output says about its neighbours, in words, one line:
/// empty when it says nothing.
pub fn mark_words(marks: myna_graphs::command_output::Marks) -> String {
    use myna_graphs::command_output::Part;
    let named = [
        (marks.before, Part::JoinPrevious),
        (marks.after, Part::JoinNext),
        (marks.capital, Part::Capitalise),
    ];
    let words: Vec<String> = named
        .iter()
        .filter(|(on, _)| *on)
        .filter_map(|(_, part)| part_chip(part).map(|(_, name)| name))
        .collect();
    words.join(" \u{b7} ")
}

/// A command's output said in words, for assistive technology.
pub fn output_spoken(raw: &str) -> String {
    use myna_graphs::command_output::{Part, parse_raw};
    let Some(parts) = parse_raw(raw) else {
        return raw.to_owned();
    };
    parts
        .iter()
        .map(|part| {
            if let Part::Text(text) = part {
                text.clone()
            } else {
                part_chip(part).map(|(_, name)| name).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRowView {
    pub group: String,
    pub key: String,
    pub value: String,
    /// Every cell, the key first, a missing one at its default.
    pub cells: Vec<String>,
    pub state: State,
}

impl TableRowView {
    /// "Changed" and "Yours" in words, nothing for a shipped row.
    pub fn state_text(&self) -> String {
        match self.state {
            State::Shipped => String::new(),
            State::Changed(_) => gettextrs::gettext("Changed"),
            State::Yours => gettextrs::gettext("Yours"),
            State::Removed => gettextrs::gettext("Deleted"),
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.key.to_lowercase().contains(&query)
            || self.value.to_lowercase().contains(&query)
    }
}

/// What a row can change.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Set { key: String, value: String },
    Reset { key: String },
    ResetAll,
    Table { key: String, edit: TableEdit },
}

#[derive(Clone, Debug, PartialEq)]
pub enum TableEdit {
    /// Change the row known as `was`: what it is said as, and what it types.
    Set {
        was: String,
        key: String,
        value: String,
    },
    Add {
        key: String,
        value: String,
    },
    Delete(String),
    Restore(String),
    Reset(String),
}

/// A change made: the params to store and what to tell the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub values: Values,
    /// For a toast and a screen reader; empty for a plain edit.
    pub said: String,
    /// Whether a toast offers Undo: a reset or a delete.
    pub undo: bool,
}

pub fn invalid_text(why: &Invalid) -> String {
    use gettextrs::gettext;
    match why {
        Invalid::Required => gettext("This is needed"),
        Invalid::NotBoolean | Invalid::NotChoice => gettext("Choose one of the offered values"),
        Invalid::NotNumber => gettext("Enter a number"),
        Invalid::OutOfRange { min, max } => {
            let (min, max) = (min.map(trim_number), max.map(trim_number));
            match (min, max) {
                (Some(a), Some(b)) => gettext("Between {min} and {max}")
                    .replace("{min}", &a)
                    .replace("{max}", &b),
                (Some(a), None) => gettext("At least {min}").replace("{min}", &a),
                (None, Some(b)) => gettext("At most {max}").replace("{max}", &b),
                (None, None) => gettext("Enter a number"),
            }
        }
        Invalid::NotUrl => gettext("Enter a web address"),
        Invalid::Syntax(why) => {
            // TRANSLATORS: {why} is what is wrong with a regular expression, in English.
            gettext("Not a valid regular expression: {why}").replace("{why}", why)
        }
        Invalid::Pattern(message) if message.is_empty() => gettext("This is not accepted"),
        Invalid::Pattern(message) => gettext(message),
        Invalid::Duplicate => gettext("Already a row"),
        Invalid::Table(_) => gettext("This is not accepted"),
    }
}

fn trim_number(n: f64) -> String {
    let text = format!("{n:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn digits(step: f64) -> u32 {
    let mut digits = 0_u32;
    while digits < 4
        && (step * 10f64.powi(i32::try_from(digits).unwrap_or(0)))
            .fract()
            .abs()
            > 1e-9
    {
        digits += 1;
    }
    digits
}

fn value_of(spec: &OptionSpec, values: &Values) -> String {
    values
        .get(&spec.key)
        .cloned()
        .unwrap_or_else(|| spec.default_value())
}

/// Whether two values mean the same: numbers by value, sets by members.
fn same(spec: &OptionSpec, a: &str, b: &str) -> bool {
    match spec.kind {
        Kind::Number => match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
            (Ok(a), Ok(b)) => (a - b).abs() < 1e-9,
            _ => a == b,
        },
        Kind::Set => {
            let sorted = |v: &str| {
                let mut words: Vec<&str> = v.split_whitespace().collect();
                words.sort_unstable();
                words.join(" ")
            };
            sorted(a) == sorted(b)
        }
        Kind::Table => a.trim() == b.trim(),
        Kind::Boolean
        | Kind::Choice
        | Kind::String
        | Kind::Text
        | Kind::Url
        | Kind::Secret
        | Kind::Group
        | Kind::Custom
        | Kind::Unknown => a == b,
    }
}

fn is_changed(spec: &OptionSpec, values: &Values) -> bool {
    let Some(value) = values.get(&spec.key) else {
        return false;
    };
    !same(spec, value, &spec.default_value())
}

/// The options a step shows, advanced ones last under "More options".
fn arranged(options: &[OptionSpec]) -> Vec<OptionSpec> {
    let (plain, more): (Vec<_>, Vec<_>) = options.iter().cloned().partition(|o| !o.advanced);
    let mut out = plain;
    if !more.is_empty() {
        out.push(OptionSpec {
            key: "more-options".into(),
            kind: Kind::Group,
            label: "More options".into(),
            collapsed: true,
            options: more,
            ..Default::default()
        });
    }
    out
}

/// The page of `task`, given the step's `values`, the language it reads and
/// which secrets are in the keyring.
/// `task` with the choice of an option the provider lists starting at the
/// first one it lists.
fn resolved(task: &Task) -> Task {
    fn settle(options: &mut [OptionSpec]) {
        for option in options {
            if !option.choices_from.is_empty() && option.default.is_none() {
                option.default = option.choices.first().map(|c| c.value.clone());
            }
            settle(&mut option.options);
        }
    }
    let mut task = task.clone();
    settle(&mut task.options);
    task
}

pub fn page(
    task: &Task,
    label: &str,
    values: &Values,
    language: &str,
    secret_set: &dyn Fn(&str) -> bool,
) -> Page {
    let task = &resolved(task);
    let values = &schema::for_language(&task.options, values, language);
    let options = arranged(&task.options);
    let rows = rows(&options, &options, values, language, secret_set);
    let count = schema::leaves(&task.options).len();
    let changed = schema::leaves(&task.options)
        .iter()
        .any(|o| is_changed(o, values) || (o.kind == Kind::Secret && secret_set(&o.key)));
    Page {
        title: label.to_owned(),
        description: gettextrs::gettext(&task.description),
        example: task
            .example
            .as_ref()
            .map(|e| (e.before.clone(), e.after.clone())),
        searchable: count > SEARCH_PAST,
        rows,
        changed,
    }
}

fn rows(
    options: &[OptionSpec],
    root: &[OptionSpec],
    values: &Values,
    language: &str,
    secret_set: &dyn Fn(&str) -> bool,
) -> Vec<Row> {
    let shown = |key: &str| {
        let spec = schema::find(root, key);
        spec.map_or_else(String::new, |s| value_of(s, values))
    };
    let mut out = Vec::new();
    for spec in options {
        if spec.kind == Kind::Unknown || !spec.visible(shown) {
            continue;
        }
        out.push(row(spec, root, values, language, secret_set));
    }
    out
}

fn translated(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        gettextrs::gettext(text)
    }
}

fn choice_body(spec: &OptionSpec, value: &str) -> Body {
    let mut choices: Vec<(String, String)> = spec
        .choices
        .iter()
        .map(|c| (c.value.clone(), translated(&c.label)))
        .collect();
    if choices.is_empty() && !spec.choices_from.is_empty() {
        choices.push((String::new(), gettextrs::gettext("None installed")));
    }
    let selected = choices.iter().position(|(v, _)| v == value).unwrap_or(0);
    Body::Choice { choices, selected }
}

fn row(
    spec: &OptionSpec,
    root: &[OptionSpec],
    values: &Values,
    language: &str,
    secret_set: &dyn Fn(&str) -> bool,
) -> Row {
    let value = value_of(spec, values);
    let stored = values.get(&spec.key);
    let error = match spec.kind {
        Kind::Secret | Kind::Group => None,
        Kind::Boolean
        | Kind::Choice
        | Kind::Set
        | Kind::String
        | Kind::Text
        | Kind::Number
        | Kind::Url
        | Kind::Table
        | Kind::Custom
        | Kind::Unknown => stored
            .and_then(|v| spec.check(v).err())
            .map(|e| invalid_text(&e)),
    };
    let body = match spec.kind {
        Kind::Boolean => Body::Switch(value == "true"),
        Kind::Choice => choice_body(spec, &value),
        Kind::Set => {
            let on: Vec<&str> = value.split_whitespace().collect();
            Body::Set(
                spec.choices
                    .iter()
                    .map(|c| SetItem {
                        on: on.contains(&c.value.as_str()),
                        value: c.value.clone(),
                        label: translated(&c.label),
                        help: translated(&c.help),
                    })
                    .collect(),
            )
        }
        Kind::Text | Kind::String | Kind::Url => Body::Text {
            text: value,
            multiline: spec.kind == Kind::Text,
        },
        Kind::Number => {
            let step = spec.step.unwrap_or(1.0);
            Body::Number {
                value: value
                    .trim()
                    .parse()
                    .unwrap_or_else(|_| spec.min.unwrap_or(0.0)),
                min: spec.min.unwrap_or(f64::MIN),
                max: spec.max.unwrap_or(f64::MAX),
                step,
                digits: digits(step),
                unit: spec.unit.clone(),
            }
        }
        Kind::Secret => Body::Secret {
            is_set: secret_set(&spec.key),
        },
        Kind::Table => Body::Table(table_body(spec, &value, language, root, values)),
        Kind::Group => Body::Group {
            collapsed: spec.collapsed,
            rows: rows(&spec.options, root, values, language, secret_set),
        },
        Kind::Custom => Body::Custom {
            widget: spec.widget.clone(),
            value,
        },
        Kind::Unknown => Body::Switch(false),
    };
    let changed = match spec.kind {
        Kind::Secret => secret_set(&spec.key),
        Kind::Group => schema::leaves(&spec.options)
            .iter()
            .any(|o| is_changed(o, values)),
        Kind::Boolean
        | Kind::Choice
        | Kind::Set
        | Kind::String
        | Kind::Text
        | Kind::Number
        | Kind::Url
        | Kind::Table
        | Kind::Custom
        | Kind::Unknown => is_changed(spec, values),
    };
    Row {
        key: spec.key.clone(),
        title: translated(&spec.label),
        help: translated(&spec.help),
        changed,
        error,
        plugins: !spec.plugins.is_empty(),
        body,
    }
}

/// The headings of a table whose rows are in groups: each group in the
/// order the rows bring it, labelled and switched by the choices of the
/// option the table is `group_by`. The user's own rows come last.
fn group_views(
    spec: &OptionSpec,
    rows: &[table_diff::Shown],
    root: &[OptionSpec],
    values: &Values,
) -> Vec<GroupView> {
    let Some(by) = schema::find(root, &spec.group_by) else {
        return Vec::new();
    };
    let listened = value_of(by, values);
    let listened: Vec<&str> = listened.split_whitespace().collect();
    let mut names: Vec<&str> = Vec::new();
    for row in rows {
        if !names.contains(&row.group.as_str()) {
            names.push(&row.group);
        }
    }
    names.sort_by_key(|name| name.is_empty());
    names
        .into_iter()
        .map(|name| {
            let choice = by.choices.iter().find(|c| c.value == name);
            let label = match (choice, name.is_empty()) {
                (Some(choice), _) => translated(&choice.label),
                (None, true) => gettextrs::gettext("Yours"),
                (None, false) => name.to_owned(),
            };
            GroupView {
                name: name.to_owned(),
                label,
                on: name.is_empty() || listened.contains(&name),
            }
        })
        .collect()
}

fn table_body(
    spec: &OptionSpec,
    value: &str,
    language: &str,
    root: &[OptionSpec],
    values: &Values,
) -> TableBody {
    let diff = table_diff::parse(value).ok().unwrap_or_default();
    let shown = table_diff::shown(spec.rows_for(language), &diff);
    let groups = group_views(spec, &shown, root, values);
    let mut shown = shown;
    if !groups.is_empty() {
        let at = |group: &str| groups.iter().position(|g| g.name == group);
        shown.sort_by_key(|r| at(&r.group));
    }
    let rows = shown
        .into_iter()
        .map(|r| TableRowView {
            group: r.group,
            cells: spec.cells(&r.key, &r.value),
            key: r.key,
            value: r.value,
            state: r.state,
        })
        .collect();
    TableBody {
        columns: spec
            .columns
            .iter()
            .map(|c| ColumnView {
                key: c.key.clone(),
                label: translated(&c.label),
                kind: c.kind,
                command_output: c.format == myna_graphs::command_output::FORMAT,
                choices: c
                    .choices
                    .iter()
                    .map(|choice| (choice.value.clone(), translated(&choice.label)))
                    .collect(),
                default: c.default.clone().unwrap_or_default(),
            })
            .collect(),
        rows,
        groups,
        language: language.to_owned(),
        add_label: if spec.add_label.is_empty() {
            gettextrs::gettext("Add Row")
        } else {
            gettextrs::gettext(&spec.add_label)
        },
    }
}

/// Whether an option, or any it holds, matches a search.
pub fn matches(row: &Row, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let says = |text: &str| text.to_lowercase().contains(&query);
    let inside = match &row.body {
        Body::Group { rows, .. } => rows.iter().any(|r| matches(r, &query)),
        Body::Set(items) => items.iter().any(|i| says(&i.label) || says(&i.help)),
        Body::Choice { choices, .. } => choices.iter().any(|(_, label)| says(label)),
        Body::Table(table) => table.rows.iter().any(|r| r.matches(&query)),
        Body::Switch(_)
        | Body::Custom { .. }
        | Body::Text { .. }
        | Body::Number { .. }
        | Body::Secret { .. } => false,
    };
    says(&row.title) || says(&row.help) || inside
}

fn store(spec: &OptionSpec, values: &mut Values, value: String) {
    let blank = value.is_empty() && !matches!(spec.kind, Kind::Text | Kind::String);
    if blank || same(spec, &value, &spec.default_value()) {
        values.remove(&spec.key);
    } else {
        values.insert(spec.key.clone(), value);
    }
}

fn leaf<'a>(options: &'a [OptionSpec], key: &str) -> Option<&'a OptionSpec> {
    schema::find(options, key)
}

/// Make `change` to a step's `values`. Refused with why, and nothing to
/// write, when a value is not one the option accepts.
pub fn apply(
    task: &Task,
    language: &str,
    stored: &Values,
    change: Change,
) -> Result<Applied, Invalid> {
    let task = &resolved(task);
    let options = &task.options;
    let values = &schema::for_language(options, stored, language);
    let mut next = values.clone();
    let title = |key: &str| leaf(options, key).map_or_else(String::new, |o| translated(&o.label));
    let (said, undo) = match change {
        Change::Set { key, value } => {
            let Some(spec) = leaf(options, &key) else {
                return Err(Invalid::Table("no such option".into()));
            };
            spec.check(&value)?;
            store(spec, &mut next, value);
            (String::new(), false)
        }
        Change::Reset { key } => {
            next.remove(&key);
            // TRANSLATORS: announced after a setting is reset; {setting} is its name.
            let said = gettextrs::gettext("{setting} reset").replace("{setting}", &title(&key));
            (said, true)
        }
        Change::ResetAll => {
            for spec in schema::leaves(options) {
                next.remove(&spec.key);
            }
            (gettextrs::gettext("All settings reset"), true)
        }
        Change::Table { key, edit } => {
            let Some(spec) = leaf(options, &key).filter(|s| s.is_diff_table()) else {
                return Err(Invalid::Table("no such table".into()));
            };
            let (text, said, undo) = table_change(spec, language, values, edit)?;
            spec.check(&text)?;
            store(spec, &mut next, text);
            (said, undo)
        }
    };
    Ok(Applied {
        values: stored_for(options, stored, next, language),
        said,
        undo,
    })
}

/// `edited`, made on what a step reads in `language`, as the step stores
/// it: a table's difference goes back under its language, the other
/// languages' stay as they were.
fn stored_for(options: &[OptionSpec], stored: &Values, edited: Values, language: &str) -> Values {
    let mut out = edited;
    if schema::language_key(language).is_empty() {
        return out;
    }
    for spec in schema::leaves(options)
        .into_iter()
        .filter(|o| o.per_language())
    {
        let own = spec.param_key(language);
        let prefix = format!("{}.", spec.key);
        let kept = stored
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix) && **k != own);
        let edit = out.remove(&spec.key);
        out.extend(kept.map(|(k, v)| (k.clone(), v.clone())));
        out.extend(edit.map(|v| (own, v)));
    }
    out
}

fn table_change(
    spec: &OptionSpec,
    language: &str,
    values: &Values,
    edit: TableEdit,
) -> Result<(String, String, bool), Invalid> {
    use gettextrs::gettext;
    let mut diff = table_diff::parse(values.get(&spec.key).map_or("", String::as_str))
        .map_err(|e| Invalid::Table(e.to_string()))?;
    let shipped = spec.rows_for(language);
    let taken = |diff: &Diff, key: &str, but: &str| {
        let others = table_diff::shown(shipped, diff);
        others.iter().any(|r| {
            table_diff::norm(&r.key) == table_diff::norm(key)
                && table_diff::norm(&r.key) != table_diff::norm(but)
                && r.state != State::Removed
        })
    };
    let mut said = String::new();
    let mut undo = false;
    match edit {
        TableEdit::Add { key, value } => {
            if key.trim().is_empty() {
                return Err(Invalid::Required);
            }
            if taken(&diff, &key, "") {
                return Err(Invalid::Duplicate);
            }
            diff.set(shipped, &key, &value);
        }
        TableEdit::Set { was, key, value } => {
            if key.trim().is_empty() {
                return Err(Invalid::Required);
            }
            let renamed = table_diff::norm(&was) != table_diff::norm(&key);
            if renamed && taken(&diff, &key, &was) {
                return Err(Invalid::Duplicate);
            }
            if renamed {
                // Taking away a shipped phrase and saying it another way.
                diff.delete(shipped, &was);
            }
            diff.set(shipped, &key, &value);
        }
        TableEdit::Delete(key) => {
            diff.delete(shipped, &key);
            // TRANSLATORS: announced after a row is deleted; {row} is what it said.
            said = gettext("{row} deleted").replace("{row}", &key);
            undo = true;
        }
        TableEdit::Restore(key) | TableEdit::Reset(key) => {
            diff.reset(&key);
            said = gettext("{row} reset").replace("{row}", &key);
            undo = true;
        }
    }
    Ok((diff.render(), said, undo))
}

/// The keyring item of a secret option: which setup and step, and which
/// option. Never the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretId {
    pub setup: String,
    pub task: String,
    pub key: String,
}

/// Where secrets live. Settings writes them; they never reach the keyfile.
pub trait SecretStore {
    fn is_set(&self, id: &SecretId) -> bool;
    fn set(&self, id: &SecretId, value: &str) -> Result<(), String>;
    fn clear(&self, id: &SecretId) -> Result<(), String>;
}

/// Whether any setting of `task` in `values` differs from how it ships.
pub fn changed(task: &Task, values: &Values) -> bool {
    let task = &resolved(task);
    let kept = |o: &OptionSpec| {
        let prefix = format!("{}.", o.key);
        o.per_language() && values.keys().any(|k| k.starts_with(&prefix))
    };
    schema::leaves(&task.options)
        .iter()
        .any(|o| is_changed(o, values) || kept(o))
}

/// Every secret option a task declares, so "Reset all" clears them.
pub fn secret_keys(task: &Task) -> Vec<String> {
    let leaves = schema::leaves(&task.options);
    leaves
        .iter()
        .filter(|o| o.kind == Kind::Secret)
        .map(|o| o.key.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::step_options::TableRow;

    fn task(options: &str) -> Task {
        Task {
            task: "text.demo".into(),
            label: "Demo".into(),
            description: "Does a demo.".into(),
            options: serde_json::from_str(options).unwrap(),
            ..Default::default()
        }
    }

    fn values(pairs: &[(&str, &str)]) -> Values {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    const ALL: &str = r#"[
      {"key":"on","type":"boolean","label":"On","default":true},
      {"key":"pick","type":"choice","label":"Pick","default":"b",
       "choices":[{"value":"a","label":"A"},{"value":"b","label":"B"}]},
      {"key":"some","type":"set","label":"Some","default":"x y",
       "choices":[{"value":"x","label":"X"},{"value":"y","label":"Y","help":"why"},{"value":"z","label":"Z"}]},
      {"key":"name","type":"string","label":"Name","default":"gemma"},
      {"key":"say","type":"text","label":"Say","required":true},
      {"key":"n","type":"number","label":"N","min":0.5,"max":30,"step":0.5,"unit":"s","default":4},
      {"key":"url","type":"url","label":"Server"},
      {"key":"key","type":"secret","label":"API key"},
      {"key":"cmds","type":"table","label":"Commands","rows_from":"data",
       "columns":[{"key":"say","label":"You say","required":true},{"key":"types","label":"Types"}],
       "rows":{"en":[{"group":"layout","cells":["new line","~\\n~"]},{"group":"quotes","cells":["end quote","~”"]}]}},
      {"key":"adv","type":"group","label":"Group","options":[
         {"key":"deep","type":"boolean","label":"Deep","visible_if":{"key":"url","matches":"^https?://localhost"}}]}
    ]"#;

    fn view(values: &Values) -> Page {
        page(&task(ALL), "Demo", values, "en", &|_| false)
    }

    fn row<'a>(page: &'a Page, key: &str) -> &'a Row {
        page.rows.iter().find(|r| r.key == key).unwrap()
    }

    #[test]
    fn every_type_shows_its_value_or_its_default_and_is_unchanged_until_edited() {
        let page = view(&Values::new());
        assert!(!page.changed);
        assert_eq!(row(&page, "on").body, Body::Switch(true));
        let Body::Choice { selected, .. } = &row(&page, "pick").body else {
            panic!()
        };
        assert_eq!(*selected, 1);
        let Body::Set(items) = &row(&page, "some").body else {
            panic!()
        };
        assert_eq!(
            items.iter().map(|i| i.on).collect::<Vec<_>>(),
            [true, true, false]
        );
        assert_eq!(items[1].help, "why");
        assert!(
            matches!(&row(&page, "n").body, Body::Number { value, digits: 1, .. } if (*value - 4.0).abs() < f64::EPSILON)
        );
        assert!(matches!(
            &row(&page, "say").body,
            Body::Text {
                multiline: true,
                ..
            }
        ));
        let Body::Table(table) = &row(&page, "cmds").body else {
            panic!()
        };
        assert_eq!(table.rows.len(), 2);
        assert!(page.rows.iter().all(|r| !r.changed && r.error.is_none()));
        assert!(page.searchable, "ten settings, more than eight");
    }

    #[test]
    fn a_hidden_option_waits_for_the_value_that_shows_it() {
        let hidden = view(&Values::new());
        let Body::Group { rows, .. } = &row(&hidden, "adv").body else {
            panic!()
        };
        assert_eq!(rows.as_slice(), []);
        let shown = view(&values(&[("url", "http://localhost:8080")]));
        let Body::Group { rows, .. } = &row(&shown, "adv").body else {
            panic!()
        };
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn a_changed_value_is_stored_and_the_default_is_not() {
        let t = task(ALL);
        let set = |values: &Values, key: &str, value: &str| {
            apply(
                &t,
                "en",
                values,
                Change::Set {
                    key: key.into(),
                    value: value.into(),
                },
            )
        };
        let a = set(&Values::new(), "n", "7.5").unwrap();
        assert_eq!(a.values, values(&[("n", "7.5")]));
        assert!(view(&a.values).changed);
        assert!(row(&view(&a.values), "n").changed);
        let back = set(&a.values, "n", "4.0").unwrap();
        assert!(back.values.is_empty(), "the default is no difference");
        let sets = set(&Values::new(), "some", "y x").unwrap();
        assert!(
            sets.values.is_empty(),
            "a set is its members, not their order"
        );
        let sets = set(&Values::new(), "some", "x y z").unwrap();
        assert_eq!(sets.values["some"], "x y z");
    }

    #[test]
    fn a_value_the_option_refuses_is_never_stored() {
        let t = task(ALL);
        let set = |key: &str, value: &str| {
            apply(
                &t,
                "en",
                &Values::new(),
                Change::Set {
                    key: key.into(),
                    value: value.into(),
                },
            )
        };
        assert!(matches!(set("n", "99"), Err(Invalid::OutOfRange { .. })));
        assert_eq!(set("url", "not a url"), Err(Invalid::NotUrl));
        assert_eq!(set("pick", "c"), Err(Invalid::NotChoice));
        assert!(set("nothing", "x").is_err());
        let bad = view(&values(&[("n", "99")]));
        assert!(row(&bad, "n").error.as_deref().unwrap().contains("Between"));
    }

    #[test]
    fn reset_removes_one_and_reset_all_every_option_but_the_steps_own() {
        let t = task(ALL);
        let now = values(&[("n", "9"), ("name", "x"), ("to", "fr")]);
        let one = apply(&t, "en", &now, Change::Reset { key: "n".into() }).unwrap();
        assert_eq!(one.values, values(&[("name", "x"), ("to", "fr")]));
        assert!(one.undo && one.said.contains("reset"));
        let all = apply(&t, "en", &now, Change::ResetAll).unwrap();
        assert_eq!(all.values, values(&[("to", "fr")]));
        assert!(all.undo);
    }

    #[test]
    #[expect(
        clippy::many_single_char_names,
        reason = "concise sequential test edit states (t, a..g)"
    )]
    fn a_table_keeps_only_the_users_difference_from_the_shipped_rows() {
        let t = task(ALL);
        let edit = |values: &Values, edit: TableEdit| {
            apply(
                &t,
                "en",
                values,
                Change::Table {
                    key: "cmds".into(),
                    edit,
                },
            )
        };
        let a = edit(
            &Values::new(),
            TableEdit::Set {
                was: "new line".into(),
                key: "new line".into(),
                value: "~\\n\\n~".into(),
            },
        )
        .unwrap();
        assert_eq!(a.values["cmds.en"], "[layout]\nnew line = ~\\n\\n~\n");
        let b = edit(
            &a.values,
            TableEdit::Add {
                key: "smiley".into(),
                value: "🙂".into(),
            },
        )
        .unwrap();
        let shown = view(&b.values);
        let Body::Table(table) = &row(&shown, "cmds").body else {
            panic!()
        };
        let states: Vec<_> = table.rows.iter().map(|r| r.state.clone()).collect();
        assert_eq!(
            states,
            [State::Changed("~\\n~".into()), State::Shipped, State::Yours]
        );
        let c = edit(&b.values, TableEdit::Delete("end quote".into())).unwrap();
        assert!(c.undo && c.said.contains("end quote"));
        assert!(c.values["cmds.en"].starts_with("-end quote\n"));
        let d = edit(&c.values, TableEdit::Restore("end quote".into())).unwrap();
        assert_eq!(d.values["cmds.en"], b.values["cmds.en"]);
        let e = edit(&d.values, TableEdit::Reset("new line".into())).unwrap();
        let f = edit(&e.values, TableEdit::Delete("smiley".into())).unwrap();
        assert!(f.values.is_empty(), "no difference left, nothing stored");
    }

    #[test]
    fn rows_are_listed_under_the_groups_the_step_names_and_say_if_it_listens() {
        let t = task(
            r#"[{"key":"groups","type":"set","label":"Listen for","default":"layout",
                 "choices":[{"value":"layout","label":"New lines"},
                            {"value":"quotes","label":"Quotes"}]},
                {"key":"cmds","type":"table","label":"Commands","rows_from":"data",
                 "group_by":"groups",
                 "columns":[{"key":"say","label":"You say"},{"key":"types","label":"Types"}],
                 "rows":{"en":[{"group":"layout","cells":["new line","~"]},
                               {"group":"layout","cells":["newline","~"]},
                               {"group":"quotes","cells":["end quote","~"]},
                               {"group":"misc","cells":["odd","x"]}]}}]"#,
        );
        let table = |values: &Values| {
            let shown = page(&t, "Demo", values, "en", &|_| false);
            let Body::Table(table) = &row(&shown, "cmds").body else {
                panic!()
            };
            table.clone()
        };
        let plain = table(&Values::new());
        let groups: Vec<_> = plain
            .groups
            .iter()
            .map(|g| (g.name.as_str(), g.label.as_str(), g.on))
            .collect();
        assert_eq!(
            groups,
            [
                ("layout", "New lines", true),
                ("quotes", "Quotes", false),
                ("misc", "misc", false)
            ]
        );
        let rows: Vec<_> = plain.rows.iter().map(|r| r.group.as_str()).collect();
        assert_eq!(rows, ["layout", "layout", "quotes", "misc"]);
        let both = values(&[("groups", "layout quotes"), ("cmds.en", "smiley = x\n")]);
        let own = table(&both);
        assert!(own.groups[1].on);
        let last = own.groups.last().unwrap();
        assert_eq!(
            (last.name.as_str(), last.label.as_str(), last.on),
            ("", "Yours", true)
        );
        let flat = view(&Values::new());
        let Body::Table(ungrouped) = &row(&flat, "cmds").body else {
            panic!()
        };
        assert_eq!(ungrouped.groups, <[GroupView; 0]>::default());
    }

    #[test]
    fn a_tables_difference_is_kept_for_the_language_it_was_made_in() {
        let t = task(ALL);
        let add = |values: &Values, language: &str, key: &str| {
            let edit = TableEdit::Add {
                key: key.into(),
                value: "x".into(),
            };
            let change = Change::Table {
                key: "cmds".into(),
                edit,
            };
            apply(&t, language, values, change).unwrap().values
        };
        let english = add(&Values::new(), "en-GB", "smiley");
        assert_eq!(english, values(&[("cmds.en", "smiley = x\n")]));
        let both = add(&english, "fr", "sourire");
        assert_eq!(
            both,
            values(&[("cmds.en", "smiley = x\n"), ("cmds.fr", "sourire = x\n")])
        );
        let yours = |values: &Values, language: &str| {
            let shown = page(&t, "Demo", values, language, &|_| false);
            let Body::Table(table) = &row(&shown, "cmds").body else {
                panic!()
            };
            let rows = table.rows.iter().filter(|r| r.state == State::Yours);
            rows.map(|r| r.key.clone()).collect::<Vec<_>>()
        };
        assert_eq!(yours(&both, "en"), ["smiley"]);
        assert_eq!(yours(&both, "fr"), ["sourire"]);
        assert_eq!(yours(&both, "de"), <[String; 0]>::default());
        assert!(changed(&t, &english));
        let reset = apply(&t, "fr", &both, Change::ResetAll).unwrap();
        assert_eq!(reset.values, values(&[("cmds.en", "smiley = x\n")]));
        let stale = values(&[("cmds", "old = x\n")]);
        assert_eq!(yours(&stale, "en"), <[String; 0]>::default());
        assert_eq!(add(&stale, "en", "a"), values(&[("cmds.en", "a = x\n")]));
    }

    #[test]
    fn a_phrase_already_a_row_is_refused_as_typed() {
        let t = task(ALL);
        let edit = |edit: TableEdit| {
            apply(
                &t,
                "en",
                &Values::new(),
                Change::Table {
                    key: "cmds".into(),
                    edit,
                },
            )
        };
        let dup = edit(TableEdit::Add {
            key: "New  Line".into(),
            value: "x".into(),
        });
        assert_eq!(dup, Err(Invalid::Duplicate));
        let rename = edit(TableEdit::Set {
            was: "end quote".into(),
            key: "new line".into(),
            value: "x".into(),
        });
        assert_eq!(rename, Err(Invalid::Duplicate));
        assert_eq!(
            edit(TableEdit::Add {
                key: " ".into(),
                value: "x".into()
            }),
            Err(Invalid::Required)
        );
    }

    #[test]
    fn saying_a_shipped_row_another_way_takes_the_shipped_phrase_away() {
        let t = task(ALL);
        let a = apply(
            &t,
            "en",
            &Values::new(),
            Change::Table {
                key: "cmds".into(),
                edit: TableEdit::Set {
                    was: "end quote".into(),
                    key: "close it".into(),
                    value: "~”".into(),
                },
            },
        )
        .unwrap();
        assert_eq!(a.values["cmds.en"], "-end quote\nclose it = ~”\n");
    }

    #[test]
    fn a_search_appears_past_eight_options_and_finds_inside_groups() {
        let many: Vec<String> = (0..9)
            .map(|i| format!(r#"{{"key":"k{i}","type":"boolean","label":"Setting {i}"}}"#))
            .collect();
        let t = task(&format!("[{}]", many.join(",")));
        let p = page(&t, "T", &Values::new(), "en", &|_| false);
        assert!(p.searchable);
        assert!(matches(&p.rows[3], "setting 3") && !matches(&p.rows[3], "setting 4"));
        let all = view(&Values::new());
        assert!(matches(row(&all, "cmds"), "end quote"), "a row of a table");
        assert!(matches(row(&all, "some"), "why"), "a choice's help");
        let local = view(&values(&[("url", "http://localhost")]));
        assert!(matches(row(&local, "adv"), "deep"), "an option in a group");
        assert!(
            !matches(row(&all, "adv"), "deep"),
            "a hidden one is not searched"
        );
        assert!(all.searchable);
    }

    #[test]
    fn advanced_options_go_under_more_options_and_a_secret_shows_only_whether_it_is_set() {
        let t = task(
            r#"[{"key":"a","type":"boolean","label":"A"},
                         {"key":"b","type":"boolean","label":"B","advanced":true},
                         {"key":"key","type":"secret","label":"Key"}]"#,
        );
        let p = page(&t, "T", &Values::new(), "en", &|k| k == "key");
        let keys: Vec<&str> = p.rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["a", "key", "more-options"]);
        assert!(matches!(
            &p.rows[2].body,
            Body::Group {
                collapsed: true,
                ..
            }
        ));
        assert_eq!(p.rows[1].body, Body::Secret { is_set: true });
        assert!(p.rows[1].changed && p.changed);
        assert_eq!(secret_keys(&t), ["key"]);
    }

    #[test]
    fn a_table_without_rows_for_the_language_still_takes_the_users_own() {
        let mut t = task(ALL);
        t.options[8].rows.insert(
            "fr".into(),
            vec![TableRow {
                group: String::new(),
                cells: vec!["a".into(), "b".into()],
            }],
        );
        let a = apply(
            &t,
            "de",
            &Values::new(),
            Change::Table {
                key: "cmds".into(),
                edit: TableEdit::Add {
                    key: "hi".into(),
                    value: "x".into(),
                },
            },
        )
        .unwrap();
        assert_eq!(a.values["cmds.de"], "hi = x\n");
    }

    const TIDY: &str = r#"[
      {"key":"model","type":"choice","label":"Model","choices_from":"models","plugins":"task",
       "choices":[{"value":"m1","label":"Model one"},{"value":"m2","label":"Model two"}]},
      {"key":"remove","type":"table","label":"Remove these","columns":[
        {"key":"pattern","label":"Remove","required":true,"validate":{"regex_when":"regex","message":"Not valid"}},
        {"key":"where","label":"Where","type":"choice","default":"anywhere",
         "choices":[{"value":"anywhere","label":"Anywhere"},{"value":"end","label":"At the end"}]},
        {"key":"regex","label":"Regular expression","type":"boolean","default":false}]}]"#;

    #[test]
    fn a_choice_the_provider_lists_starts_at_its_first_and_offers_the_plugins_page() {
        let t = task(TIDY);
        let p = page(&t, "Tidy", &Values::new(), "en", &|_| false);
        let Body::Choice { selected, choices } = &row(&p, "model").body else {
            panic!()
        };
        assert_eq!((*selected, choices.len()), (0, 2));
        assert!(row(&p, "model").plugins && !row(&p, "model").changed);
        let second = apply(
            &t,
            "en",
            &Values::new(),
            Change::Set {
                key: "model".into(),
                value: "m2".into(),
            },
        )
        .unwrap();
        assert_eq!(second.values["model"], "m2");
        let first = apply(
            &t,
            "en",
            &second.values,
            Change::Set {
                key: "model".into(),
                value: "m1".into(),
            },
        )
        .unwrap();
        assert!(first.values.is_empty(), "the first listed is the default");
        let none = task(r#"[{"key":"model","type":"choice","label":"M","choices_from":"models"}]"#);
        let p = page(&none, "T", &Values::new(), "en", &|_| false);
        let Body::Choice { choices, selected } = &p.rows[0].body else {
            panic!("the model row stays so the way to Manage Plugins does")
        };
        assert_eq!(
            (choices.len(), *selected, p.rows[0].plugins),
            (1, 0, false),
            "one placeholder, nothing to choose"
        );
        assert_eq!(choices[0].0, "");
    }

    #[test]
    fn a_command_output_is_spoken_in_words_not_escapes() {
        assert_eq!(
            output_spoken("~\\n~^"),
            "No space before, New line, No space after, Capitalise next word"
        );
        assert_eq!(output_spoken("\u{201c}~"), "\u{201c}, No space after");
        let marks = |raw: &str| myna_graphs::command_output::split_marks(raw).0;
        assert_eq!(
            mark_words(marks("\u{21e0}x\u{21e7}")),
            "No space before \u{b7} Capitalise next word"
        );
        assert_eq!(mark_words(marks("x")), "");
        assert_eq!(
            output_spoken("\\q"),
            "\\q",
            "what is not understood is read as written"
        );
    }

    #[test]
    fn a_table_words_its_add_button_from_the_schema_and_filters_past_eight_rows() {
        let spec = |extra: &str| {
            task(&format!(
                r#"[{{"key":"t","type":"table","label":"T",{extra}
                    "columns":[{{"key":"a","label":"A","type":"string"}},
                               {{"key":"b","label":"B","type":"string","format":"command_output"}}]}}]"#
            ))
        };
        let body = |t: &Task, value: &str| {
            let p = page(
                t,
                "T",
                &Values::from([("t".to_string(), value.to_string())]),
                "en",
                &|_| false,
            );
            let Body::Table(b) = p.rows[0].body.clone() else {
                panic!()
            };
            b
        };
        let named = body(&spec(r#""add_label":"Add Phrase","#), "");
        assert_eq!(named.add_label, "Add Phrase");
        assert_eq!(
            body(&spec(""), "").add_label,
            "Add Row",
            "generic when absent"
        );
        assert!(!named.columns[0].command_output && named.columns[1].command_output);
        let rows = |n: usize| {
            use std::fmt::Write as _;
            (0..n).fold(String::new(), |mut out, i| {
                writeln!(out, "w{i} = x").unwrap();
                out
            })
        };
        assert!(
            !body(&spec(""), &rows(8)).searchable(),
            "eight is not past eight"
        );
        assert!(body(&spec(""), &rows(9)).searchable());
    }

    #[test]
    fn a_removal_row_keeps_where_and_the_regex_flag_only_when_they_differ() {
        let t = task(TIDY);
        let edit = |values: &Values, key: &str, value: &str| {
            apply(
                &t,
                "en",
                values,
                Change::Table {
                    key: "remove".into(),
                    edit: TableEdit::Add {
                        key: key.into(),
                        value: value.into(),
                    },
                },
            )
        };
        let a = edit(&Values::new(), "Yeah.", "end").unwrap();
        assert_eq!(a.values["remove"], "Yeah. = end\n");
        let p = page(&t, "Tidy", &a.values, "en", &|_| false);
        let Body::Table(table) = &row(&p, "remove").body else {
            panic!()
        };
        assert_eq!(table.rows[0].cells, ["Yeah.", "end", "false"]);
        assert_eq!(table.rows[0].state, State::Yours);
        assert_eq!(table.value(&["anywhere".into(), "false".into()]), "");
        assert_eq!(table.value(&["end".into(), "true".into()]), "end\ttrue");
        let b = edit(&Values::new(), "um+", "anywhere\ttrue").unwrap();
        assert_eq!(b.values["remove"], "um+ = anywhere\ttrue\n");
    }

    #[test]
    fn an_invalid_regular_expression_is_refused_with_a_readable_reason() {
        let t = task(TIDY);
        let add = |value: &str| {
            apply(
                &t,
                "en",
                &Values::new(),
                Change::Table {
                    key: "remove".into(),
                    edit: TableEdit::Add {
                        key: "(oops".into(),
                        value: value.into(),
                    },
                },
            )
        };
        assert!(add("end").is_ok(), "as plain text it is only a phrase");
        let Err(why) = add("end\ttrue") else {
            panic!("refused")
        };
        assert!(
            invalid_text(&why).contains("unclosed group"),
            "{}",
            invalid_text(&why)
        );
    }
}
