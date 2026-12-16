//! What a step lets the user tune, as its provider declares it in data: the
//! schema Settings draws one generic page from and the provider checks again.
//! No step is named here. Values are strings, the shape of a graph step's
//! `params`: booleans `true` or `false`, sets space-separated, numbers as
//! written, a table as the user's difference from its shipped rows
//! (`table_diff`). A secret is never a param: it lives in the keyring.
//!
//! The design is `~/myna-processing-graphs/design/step-settings.md`.

use std::collections::BTreeMap;

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};

use crate::table_diff;

/// The closed set of option types. One a newer provider declares reads as
/// `Unknown` and is left off the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Boolean,
    /// One of `choices`.
    Choice,
    /// Some of `choices`.
    Set,
    #[default]
    String,
    /// Several lines.
    Text,
    Number,
    Url,
    Secret,
    /// Rows of cells; see `columns`.
    Table,
    /// Nested `options`.
    Group,
    /// A genuinely custom value editor, selected by `OptionSpec::widget`.
    /// Hosts dispatch only identifiers they explicitly register, never load
    /// provider code. Unsupported widgets are omitted without losing params.
    Custom,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
}

/// A pattern a value must match, or a message when it does not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Validate {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pattern: String,
    /// What the user reads under the field; a msgid the provider's catalog
    /// translates.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// For a table column: the key of a boolean column of the same row that,
    /// when `true`, makes this cell a regular expression it must be.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub regex_when: String,
}

/// Shown only while another option has a value: `key` equals `equals`, or
/// matches the pattern `matches`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibleIf {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub key: String,
    pub label: String,
    #[serde(default, rename = "type")]
    pub kind: Kind,
    #[serde(default)]
    pub required: bool,
    /// How Settings shows a cell: `command_output` reads the escapes of what
    /// a command types as parts (`command_output::FORMAT`). Unset is plain.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validate: Option<Validate>,
    /// For a choice column: what it offers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
    /// What a row has in this column until the user says otherwise.
    #[serde(
        default,
        deserialize_with = "scalar",
        skip_serializing_if = "Option::is_none"
    )]
    pub default: Option<String>,
}

/// One row of a table's shipped rows: its cells in column order, and the
/// group of the data file it came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRow {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    pub cells: Vec<String>,
}

fn scalar<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    use serde_json::Value;
    Ok(match Option::<Value>::deserialize(d)? {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s),
        Some(other) => Some(other.to_string()),
    })
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "serde deserialize_with signature requires Result"
)]
fn number<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(Option::<f64>::deserialize(d).unwrap_or(None))
}

/// One option as a provider declares it in its task entry.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OptionSpec {
    pub key: String,
    #[serde(default, rename = "type")]
    pub kind: Kind,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    /// Host-registered widget identifier for `Custom` (for example,
    /// `example.template`). The editor reads and writes one string param;
    /// defaults, validation, visibility and reset follow the standard contract.
    /// Prefer standard kinds; this is not a forward-compatibility marker.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub widget: String,
    /// The value while the step has none, as a string.
    #[serde(
        default,
        deserialize_with = "scalar",
        skip_serializing_if = "Option::is_none"
    )]
    pub default: Option<String>,
    #[serde(default)]
    pub required: bool,
    /// Listed under "More options" instead of among the first.
    #[serde(default)]
    pub advanced: bool,
    /// A group that starts closed.
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
    /// `models`: the provider lists the installed models of the step's
    /// task as the choices.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub choices_from: String,
    /// The category of the Plugins page that installs more of what this
    /// option chooses between; the page offers a way there.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plugins: String,
    #[serde(
        default,
        deserialize_with = "number",
        skip_serializing_if = "Option::is_none"
    )]
    pub min: Option<f64>,
    #[serde(
        default,
        deserialize_with = "number",
        skip_serializing_if = "Option::is_none"
    )]
    pub max: Option<f64>,
    #[serde(
        default,
        deserialize_with = "number",
        skip_serializing_if = "Option::is_none"
    )]
    pub step: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validate: Option<Validate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_if: Option<VisibleIf>,
    /// A table's columns. The first is its key: the phrase a row is
    /// known by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<Column>,
    /// A table's button to add a row, a msgid its provider's catalog
    /// translates; unset reads as a generic "Add Row".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub add_label: String,
    /// `data` for a table whose shipped rows the provider serves in `rows`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rows_from: String,
    /// For a table whose rows come in groups: the key of the set option
    /// that names and switches those groups, whose choices label the
    /// headings the rows are listed under.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group_by: String,
    /// The shipped rows by language tag, filled in by the provider, never
    /// by the data file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rows: BTreeMap<String, Vec<TableRow>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<OptionSpec>,
}

/// Why a value is refused. The page words each; a provider only skips.
#[derive(Clone, Debug, PartialEq)]
pub enum Invalid {
    Required,
    NotBoolean,
    NotChoice,
    NotNumber,
    OutOfRange {
        min: Option<f64>,
        max: Option<f64>,
    },
    NotUrl,
    /// A cell that must be a regular expression is not one; what is wrong.
    Syntax(String),
    /// A table row says what another already says.
    Duplicate,
    /// A pattern failed; the provider's own message, possibly empty.
    Pattern(String),
    /// A table's text does not read, or a row fails its column.
    Table(String),
}

fn matches(pattern: &str, value: &str) -> bool {
    // A pattern that does not compile refuses nothing: it is the
    // provider's mistake, not the user's.
    Regex::new(pattern).map_or(true, |re| re.is_match(value))
}

impl OptionSpec {
    /// The value an unset option reads as.
    pub fn default_value(&self) -> String {
        match (&self.default, self.kind) {
            (Some(default), _) => default.clone(),
            (None, Kind::Boolean) => "false".into(),
            (None, Kind::Number) => self.min.map(|m| m.to_string()).unwrap_or_default(),
            (None, _) => String::new(),
        }
    }

    /// Whether the shipped rows come by language, so the user's difference
    /// from them is kept per language too.
    pub fn per_language(&self) -> bool {
        self.kind == Kind::Table && !self.rows_from.is_empty()
    }

    /// The param this option is stored under for `language`.
    pub fn param_key(&self, language: &str) -> String {
        match language_key(language) {
            tag if self.per_language() && !tag.is_empty() => format!("{}.{tag}", self.key),
            _ => self.key.clone(),
        }
    }

    /// Whether this option holds a value of its own: not a group, not a type
    /// this client does not know.
    pub fn holds_value(&self) -> bool {
        !matches!(self.kind, Kind::Group | Kind::Unknown)
    }

    /// The first column's key and the value column of a two-column table.
    pub fn is_diff_table(&self) -> bool {
        self.kind == Kind::Table && self.columns.len() >= 2
    }

    /// The cells of a row of this table: its key, then the value's cells
    /// (tab separated), each missing one at its column's default.
    pub fn cells(&self, key: &str, value: &str) -> Vec<String> {
        let mut cells = vec![key.to_owned()];
        let mut rest = value.split('\t').filter(|_| !value.is_empty());
        for column in self.columns.iter().skip(1) {
            let cell = rest.next().map(str::to_owned);
            cells.push(cell.unwrap_or_else(|| column.default.clone().unwrap_or_default()));
        }
        cells
    }

    /// The value of a row from its cells after the key, the reverse of
    /// [`OptionSpec::cells`]; trailing cells at their default are left off.
    pub fn value_of_cells(&self, rest: &[String]) -> String {
        let mut cells: Vec<&str> = rest.iter().map(String::as_str).collect();
        while let Some(last) = cells.last() {
            let at = cells.len();
            let default = self.columns.get(at).and_then(|c| c.default.as_deref());
            if *last == default.unwrap_or_default() {
                cells.pop();
            } else {
                break;
            }
        }
        cells.join("\t")
    }

    /// Shipped rows for a language: its tag, else its primary language.
    pub fn rows_for(&self, language: &str) -> &[TableRow] {
        let primary = language.split(['-', '_']).next().unwrap_or_default();
        let by = |tag: &str| self.rows.get(tag).map(Vec::as_slice);
        by(language)
            .or_else(|| by(primary))
            .or_else(|| by(""))
            .unwrap_or_default()
    }

    /// Whether `value` is one this option accepts. An empty value is the
    /// default, so only a required option refuses it.
    pub fn check(&self, value: &str) -> Result<(), Invalid> {
        if value.is_empty() {
            return if self.required && self.default_value().is_empty() {
                Err(Invalid::Required)
            } else {
                Ok(())
            };
        }
        match self.kind {
            Kind::Boolean if !matches!(value, "true" | "false") => return Err(Invalid::NotBoolean),
            Kind::Choice if !self.choices.iter().any(|c| c.value == value) => {
                return Err(Invalid::NotChoice);
            }
            Kind::Set => {
                let known = |v: &str| self.choices.iter().any(|c| c.value == v);
                if !value.split_whitespace().all(known) {
                    return Err(Invalid::NotChoice);
                }
            }
            Kind::Number => {
                let n: f64 = value.trim().parse().ok().ok_or(Invalid::NotNumber)?;
                let low = self.min.is_some_and(|m| n < m);
                let high = self.max.is_some_and(|m| n > m);
                if !n.is_finite() || low || high {
                    return Err(Invalid::OutOfRange {
                        min: self.min,
                        max: self.max,
                    });
                }
            }
            Kind::Url if !is_url(value) => return Err(Invalid::NotUrl),
            Kind::Table => return self.check_table(value),
            Kind::Boolean
            | Kind::Choice
            | Kind::String
            | Kind::Text
            | Kind::Url
            | Kind::Secret
            | Kind::Group
            | Kind::Custom
            | Kind::Unknown => {}
        }
        if let Some(rule) = &self.validate {
            if !rule.pattern.is_empty() && !matches(&rule.pattern, value) {
                return Err(Invalid::Pattern(rule.message.clone()));
            }
        }
        Ok(())
    }

    fn check_table(&self, value: &str) -> Result<(), Invalid> {
        if !self.is_diff_table() {
            return Err(Invalid::Table("a table needs two columns".into()));
        }
        let diff = table_diff::parse(value).map_err(|e| Invalid::Table(e.to_string()))?;
        for row in &diff.rows {
            if row.value.split('\t').count() > self.columns.len() - 1 {
                return Err(Invalid::Table("too many cells".into()));
            }
            let cells = self.cells(&row.key, &row.value);
            for (column, cell) in self.columns.iter().zip(&cells) {
                column.check(cell, &self.columns, &cells)?;
            }
        }
        Ok(())
    }

    /// Whether the option is shown, given the values the step has.
    pub fn visible(&self, value_of: impl Fn(&str) -> String) -> bool {
        let Some(rule) = &self.visible_if else {
            return true;
        };
        let value = value_of(&rule.key);
        let equal = rule.equals.as_ref().is_none_or(|e| *e == value);
        let like = rule.matches.as_ref().is_none_or(|p| matches(p, &value));
        equal && like
    }
}

impl Column {
    /// Whether `cell` suits this column of the row `cells`.
    fn check(&self, cell: &str, columns: &[Column], cells: &[String]) -> Result<(), Invalid> {
        if cell.is_empty() && self.required {
            return Err(Invalid::Table(format!("{} is empty", self.label)));
        }
        match self.kind {
            Kind::Boolean if !matches!(cell, "true" | "false") => return Err(Invalid::NotBoolean),
            Kind::Choice if !self.choices.iter().any(|c| c.value == cell) => {
                return Err(Invalid::NotChoice);
            }
            Kind::Boolean
            | Kind::Choice
            | Kind::Set
            | Kind::String
            | Kind::Text
            | Kind::Number
            | Kind::Url
            | Kind::Secret
            | Kind::Table
            | Kind::Group
            | Kind::Custom
            | Kind::Unknown => {}
        }
        let Some(rule) = &self.validate else {
            return Ok(());
        };
        if !cell.is_empty() && !rule.pattern.is_empty() && !matches(&rule.pattern, cell) {
            return Err(Invalid::Pattern(rule.message.clone()));
        }
        let at = columns.iter().position(|c| c.key == rule.regex_when);
        let is_regex = at.and_then(|at| cells.get(at)).is_some_and(|c| c == "true");
        if is_regex {
            if let Err(why) = compile_user_regex(cell) {
                return Err(Invalid::Syntax(why));
            }
        }
        Ok(())
    }
}

/// How large a user's regular expression may compile to, and how deeply it
/// may nest: matching is linear in the text whatever it says.
pub const REGEX_SIZE_LIMIT: usize = 1 << 18;
pub const REGEX_NEST_LIMIT: u32 = 32;

/// Compile a user's pattern within the limits; `Err` is what is wrong, in
/// one line.
pub fn compile_user_regex(pattern: &str) -> Result<Regex, String> {
    regex::RegexBuilder::new(pattern)
        .size_limit(REGEX_SIZE_LIMIT)
        .nest_limit(REGEX_NEST_LIMIT)
        .build()
        .map_err(|e| {
            let text = e.to_string();
            let line = text.lines().rev().find_map(|l| l.strip_prefix("error: "));
            line.unwrap_or(&text).to_owned()
        })
}

fn is_url(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    let scheme_ok = !scheme.is_empty()
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    scheme_ok && !rest.is_empty() && !value.contains(char::is_whitespace)
}

/// The language a table's difference is kept under: its primary subtag,
/// lower case. Empty when the language is not known.
pub fn language_key(language: &str) -> String {
    language
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

/// `params` as a model reads them for `language`: each table whose shipped
/// rows come by language (`key.<language>` in the store) is read as plain
/// `key`, the other languages' differences and a stale plain `key` left
/// out. With no language everything is as stored.
pub fn for_language(
    options: &[OptionSpec],
    params: &BTreeMap<String, String>,
    language: &str,
) -> BTreeMap<String, String> {
    let mut out = params.clone();
    if language_key(language).is_empty() {
        return out;
    }
    for option in leaves(options).into_iter().filter(|o| o.per_language()) {
        let prefix = format!("{}.", option.key);
        out.retain(|key, _| key != &option.key && !key.starts_with(&prefix));
        if let Some(own) = params.get(&option.param_key(language)) {
            out.insert(option.key.clone(), own.clone());
        }
    }
    out
}

/// Every option with a value of its own, groups flattened, in order.
pub fn leaves(options: &[OptionSpec]) -> Vec<&OptionSpec> {
    let mut out = Vec::new();
    for option in options {
        if option.kind == Kind::Group {
            out.extend(leaves(&option.options));
        } else if option.holds_value() {
            out.push(option);
        }
    }
    out
}

/// The option named `key`, wherever it nests.
pub fn find<'a>(options: &'a [OptionSpec], key: &str) -> Option<&'a OptionSpec> {
    leaves(options).into_iter().find(|o| o.key == key)
}

/// `find`, to change what it finds.
pub fn find_mut<'a>(options: &'a mut [OptionSpec], key: &str) -> Option<&'a mut OptionSpec> {
    for option in options {
        if option.kind == Kind::Group {
            if let Some(found) = find_mut(&mut option.options, key) {
                return Some(found);
            }
        } else if option.key == key && option.holds_value() {
            return Some(option);
        }
    }
    None
}

/// Whether `params` hold only values the declared options accept. A key no
/// option declares is not this check's business (`to` is a step's own).
pub fn refusal(options: &[OptionSpec], params: &BTreeMap<String, String>) -> Option<String> {
    for option in leaves(options) {
        let Some(value) = params.get(&option.key) else {
            continue;
        };
        // What the provider lists as choices it checks against what is installed.
        let listed = !option.choices_from.is_empty();
        if option.kind != Kind::Secret && !listed && option.check(value).is_err() {
            return Some(option.key.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Vec<OptionSpec> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn the_designs_schema_reads_and_a_new_type_is_left_unknown() {
        let options = parse(
            r#"[
          {"key":"groups","type":"set","label":"Listen for","default":"layout quotes",
           "choices":[{"value":"layout","label":"New lines"},{"value":"marks","label":"Marks","help":"x"}]},
          {"key":"table","type":"table","label":"Commands","rows_from":"data",
           "columns":[{"key":"say","label":"You say","type":"string","required":true},
                      {"key":"types","label":"Myna types"}]},
          {"key":"timeout","type":"number","label":"Give up","min":0.5,"max":30,"step":0.5,"unit":"s","default":4},
          {"key":"stream","type":"boolean","label":"Stream","default":true,
           "visible_if":{"key":"endpoint","matches":"^https?://(localhost|127\\.)"}},
          {"key":"x","type":"colour","label":"Future"},
          {"key":"advanced","type":"group","label":"Advanced","collapsed":true,"options":[
             {"key":"key","type":"secret","label":"API key"}]}
        ]"#,
        );
        assert_eq!(options[0].choices[1].help, "x");
        assert_eq!(options[1].columns[0].kind, Kind::String);
        assert!(options[1].columns[0].required);
        assert_eq!(options[2].default.as_deref(), Some("4"));
        assert_eq!(options[2].max, Some(30.0));
        assert_eq!(options[3].default.as_deref(), Some("true"));
        assert_eq!(options[4].kind, Kind::Unknown);
        assert!(!options[4].holds_value());
        let keys: Vec<&str> = leaves(&options).iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["groups", "table", "timeout", "stream", "key"]);
        assert_eq!(find(&options, "key").unwrap().kind, Kind::Secret);
        let again = serde_json::to_string(&options).unwrap();
        assert_eq!(parse(&again), options);
    }

    fn spec(kind: &str, extra: &str) -> OptionSpec {
        let json = format!(r#"{{"key":"k","type":"{kind}","label":"L" {extra}}}"#);
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn custom_widgets_are_explicit_value_options_not_unknown_kinds() {
        let option = spec(
            "custom",
            r#", "widget":"example.template", "required":true,
            "validate":{"pattern":"^ok", "message":"Start with ok"}"#,
        );
        assert_eq!(option.kind, Kind::Custom);
        assert_eq!(option.widget, "example.template");
        assert!(option.holds_value());
        assert_eq!(option.check(""), Err(Invalid::Required));
        assert_eq!(
            option.check("bad"),
            Err(Invalid::Pattern("Start with ok".into()))
        );
        assert_eq!(option.check("ok template"), Ok(()));
        let encoded = serde_json::to_string(&option).unwrap();
        assert_eq!(
            serde_json::from_str::<OptionSpec>(&encoded).unwrap(),
            option
        );
        assert_eq!(spec("future-widget", "").kind, Kind::Unknown);
    }

    #[test]
    fn each_type_refuses_what_it_cannot_hold() {
        let check = |o: &OptionSpec, v: &str| o.check(v);
        let boolean = spec("boolean", "");
        assert_eq!(check(&boolean, "true"), Ok(()));
        assert_eq!(check(&boolean, "yes"), Err(Invalid::NotBoolean));
        let choice = spec("choice", r#","choices":[{"value":"a","label":"A"}]"#);
        assert_eq!(check(&choice, "a"), Ok(()));
        assert_eq!(check(&choice, "b"), Err(Invalid::NotChoice));
        let set = spec(
            "set",
            r#","choices":[{"value":"a","label":"A"},{"value":"b","label":"B"}]"#,
        );
        assert_eq!(check(&set, "a b"), Ok(()));
        assert_eq!(check(&set, "a c"), Err(Invalid::NotChoice));
        let number = spec("number", r#","min":1,"max":3"#);
        assert_eq!(check(&number, "2.5"), Ok(()));
        assert_eq!(check(&number, "x"), Err(Invalid::NotNumber));
        assert!(matches!(
            check(&number, "4"),
            Err(Invalid::OutOfRange { .. })
        ));
        assert!(check(&number, "NaN").is_err());
        let url = spec("url", "");
        assert_eq!(check(&url, "http://localhost:8080/v1"), Ok(()));
        for bad in ["localhost", "http://", "http://a b", "://x"] {
            assert_eq!(check(&url, bad), Err(Invalid::NotUrl), "{bad}");
        }
        let pattern = spec(
            "string",
            r#","validate":{"pattern":"^https?://","message":"Starts with http"}"#,
        );
        assert_eq!(
            check(&pattern, "ftp://x"),
            Err(Invalid::Pattern("Starts with http".into()))
        );
        assert_eq!(check(&pattern, ""), Ok(()));
        assert_eq!(check(&pattern, "https://x"), Ok(()));
    }

    #[test]
    fn only_a_required_option_without_a_default_refuses_nothing() {
        let required = spec("string", r#","required":true"#);
        assert_eq!(required.check(""), Err(Invalid::Required));
        let defaulted = spec("string", r#","required":true,"default":"x""#);
        assert_eq!(defaulted.check(""), Ok(()));
        assert_eq!(spec("boolean", "").default_value(), "false");
        assert_eq!(spec("number", r#","min":2"#).default_value(), "2");
    }

    #[test]
    fn a_table_is_checked_row_by_row_against_its_columns() {
        let table = spec(
            "table",
            r#","columns":[{"key":"say","label":"You say","required":true},
                           {"key":"types","label":"Types","validate":{"pattern":"^[a-z]*$","message":"letters"}}]"#,
        );
        assert_eq!(table.check("a = b\n-c"), Ok(()));
        assert_eq!(
            table.check("a = B"),
            Err(Invalid::Pattern("letters".into()))
        );
        assert!(matches!(table.check("what"), Err(Invalid::Table(_))));
        let three = spec("table", r#","columns":[{"key":"a","label":"A"}]"#);
        assert!(matches!(three.check("a = b"), Err(Invalid::Table(_))));
    }

    #[test]
    fn visibility_follows_another_options_value() {
        let local = spec(
            "boolean",
            r#","visible_if":{"key":"endpoint","matches":"^https?://(localhost|127\\.)"}"#,
        );
        let values = |v: &'static str| move |_: &str| v.to_owned();
        assert!(local.visible(values("http://localhost:1")));
        assert!(!local.visible(values("https://example.com")));
        let equals = spec("boolean", r#","visible_if":{"key":"m","equals":"x"}"#);
        assert!(equals.visible(values("x")) && !equals.visible(values("y")));
        assert!(spec("boolean", "").visible(values("")));
    }

    #[test]
    fn shipped_rows_fall_back_from_a_region_to_the_language() {
        let mut table = spec("table", "");
        let row = |s: &str| TableRow {
            group: String::new(),
            cells: vec![s.into()],
        };
        table.rows.insert("en".into(), vec![row("a")]);
        assert_eq!(table.rows_for("en-GB")[0].cells[0], "a");
        assert_eq!(table.rows_for("fr"), []);
    }

    #[test]
    fn a_table_of_shipped_rows_keeps_one_difference_per_language() {
        let options = parse(
            r#"[{"key":"table","type":"table","label":"T","rows_from":"data",
                 "columns":[{"key":"a","label":"A"},{"key":"b","label":"B"}]},
                {"key":"n","type":"number","label":"N"}]"#,
        );
        assert_eq!(options[0].param_key("fr-CA"), "table.fr");
        assert_eq!(options[0].param_key("EN"), "table.en");
        assert_eq!(options[0].param_key(""), "table");
        assert_eq!(options[1].param_key("fr"), "n");
        assert_eq!(spec("table", "").param_key("fr"), "k");
        assert_eq!(
            spec("string", r#","rows_from":"data""#).param_key("fr"),
            "k"
        );
        let stored = BTreeMap::from([
            ("table".to_owned(), "old = x".to_owned()),
            ("table.en".to_owned(), "a = b".to_owned()),
            ("table.fr".to_owned(), "c = d".to_owned()),
            ("n".to_owned(), "3".to_owned()),
            ("to".to_owned(), "es".to_owned()),
        ]);
        let for_fr = for_language(&options, &stored, "fr-FR");
        assert_eq!(for_fr["table"], "c = d");
        assert_eq!(for_fr["n"], "3");
        assert_eq!(for_fr["to"], "es");
        assert!(!for_fr.contains_key("table.en") && !for_fr.contains_key("table.fr"));
        let for_de = for_language(&options, &stored, "de");
        assert!(!for_de.contains_key("table"));
        assert_eq!(for_language(&options, &stored, "").len(), 5);
    }

    #[test]
    fn a_params_map_is_refused_by_the_first_value_its_option_rejects() {
        let options = parse(
            r#"[{"key":"n","type":"number","label":"N","max":3},
                               {"key":"s","type":"secret","label":"S"}]"#,
        );
        let params =
            |n: &str| BTreeMap::from([("n".to_owned(), n.to_owned()), ("to".into(), "x".into())]);
        assert_eq!(refusal(&options, &params("2")), None);
        assert_eq!(refusal(&options, &params("9")), Some("n".into()));
    }

    fn removals() -> OptionSpec {
        spec(
            "table",
            r#","columns":[
                {"key":"pattern","label":"Remove","required":true,
                 "validate":{"regex_when":"regex","message":"Not a pattern"}},
                {"key":"where","label":"Where","type":"choice","default":"anywhere",
                 "choices":[{"value":"anywhere","label":"Anywhere"},{"value":"end","label":"At the end"}]},
                {"key":"regex","label":"Pattern","type":"boolean","default":false}]"#,
        )
    }

    #[test]
    fn a_row_of_three_columns_keeps_only_what_differs_from_its_defaults() {
        let t = removals();
        assert_eq!(t.cells("Yeah.", ""), ["Yeah.", "anywhere", "false"]);
        assert_eq!(t.cells("Yeah.", "end"), ["Yeah.", "end", "false"]);
        assert_eq!(t.cells("a", "end\ttrue"), ["a", "end", "true"]);
        let rest = |a: &str, b: &str| vec![a.to_owned(), b.to_owned()];
        assert_eq!(t.value_of_cells(&rest("anywhere", "false")), "");
        assert_eq!(t.value_of_cells(&rest("end", "false")), "end");
        assert_eq!(
            t.value_of_cells(&rest("anywhere", "true")),
            "anywhere\ttrue"
        );
        assert_eq!(t.check("Yeah. = end"), Ok(()));
        assert_eq!(t.check("Yeah. = middle"), Err(Invalid::NotChoice));
        assert_eq!(t.check("a = end\tmaybe"), Err(Invalid::NotBoolean));
        assert!(matches!(
            t.check("a = end\tfalse\tx"),
            Err(Invalid::Table(_))
        ));
    }

    #[test]
    fn a_pattern_is_checked_as_a_regular_expression_only_when_its_row_says_so() {
        let t = removals();
        assert_eq!(
            t.check("(oops = anywhere\tfalse"),
            Ok(()),
            "plain text may hold anything"
        );
        let Err(Invalid::Syntax(why)) = t.check("(oops = anywhere\ttrue") else {
            panic!("a bad pattern");
        };
        assert!(why.contains("unclosed group"), "{why}");
        assert_eq!(t.check("yeah\\.? = end\ttrue"), Ok(()));
    }

    #[test]
    fn a_pattern_too_large_or_nested_too_deeply_is_refused_not_compiled() {
        assert!(compile_user_regex("a{1000}{1000}").is_err());
        let deep = format!("{}a{}", "(".repeat(100), ")".repeat(100));
        assert!(compile_user_regex(&deep).is_err());
        assert!(compile_user_regex("(?i)yeah\\.?$").is_ok());
    }

    #[test]
    fn a_number_may_sit_on_either_bound_and_no_further() {
        let number = spec("number", r#","min":1,"max":3"#);
        for ok in ["1", "3", " 2 "] {
            assert_eq!(number.check(ok), Ok(()), "{ok}");
        }
        for bad in ["0.99", "3.01", "inf"] {
            assert!(
                matches!(number.check(bad), Err(Invalid::OutOfRange { .. })),
                "{bad}"
            );
        }
    }

    #[test]
    fn only_a_table_of_two_columns_or_more_holds_diffs() {
        let columns = r#","columns":[{"key":"a","label":"A"},{"key":"b","label":"B"}]"#;
        assert!(spec("table", columns).is_diff_table());
        assert!(!spec("table", r#","columns":[{"key":"a","label":"A"}]"#).is_diff_table());
        assert!(!spec("string", columns).is_diff_table());
    }

    #[test]
    fn a_value_option_is_found_for_change_through_its_group_and_nothing_else_is() {
        let mut options = parse(
            r#"[
          {"key":"a","type":"string","label":"A"},
          {"key":"g","type":"group","label":"G","options":[
             {"key":"b","type":"string","label":"B"}]},
          {"key":"x","type":"colour","label":"X"}
        ]"#,
        );
        find_mut(&mut options, "b").unwrap().label = "Changed".into();
        assert_eq!(find(&options, "b").unwrap().label, "Changed");
        assert_eq!(find_mut(&mut options, "a").unwrap().key, "a");
        assert!(
            find_mut(&mut options, "g").is_none(),
            "a group holds no value"
        );
        assert!(find_mut(&mut options, "x").is_none(), "nor an unknown type");
        assert!(find_mut(&mut options, "nope").is_none());
    }
}
