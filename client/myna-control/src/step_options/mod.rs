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
mod tests;
