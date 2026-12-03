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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validate: Option<Validate>,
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
    /// `data` for a table whose shipped rows the provider serves in `rows`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rows_from: String,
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

    /// Whether this option holds a value of its own: not a group, not a type
    /// this client does not know.
    pub fn holds_value(&self) -> bool {
        !matches!(self.kind, Kind::Group | Kind::Unknown)
    }

    /// The first column's key and the value column of a two-column table.
    pub fn is_diff_table(&self) -> bool {
        self.kind == Kind::Table && self.columns.len() == 2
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
                return Err(Invalid::NotChoice)
            }
            Kind::Set => {
                let known = |v: &str| self.choices.iter().any(|c| c.value == v);
                if !value.split_whitespace().all(known) {
                    return Err(Invalid::NotChoice);
                }
            }
            Kind::Number => {
                let n: f64 = value.trim().parse().map_err(|_| Invalid::NotNumber)?;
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
            _ => {}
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
            for (column, cell) in self.columns.iter().zip([&row.key, &row.value]) {
                if cell.is_empty() && column.required {
                    return Err(Invalid::Table(format!("{} is empty", column.label)));
                }
                let rule = column.validate.as_ref().filter(|r| !r.pattern.is_empty());
                if let Some(rule) = rule {
                    if !cell.is_empty() && !matches(&rule.pattern, cell) {
                        return Err(Invalid::Pattern(rule.message.clone()));
                    }
                }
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
        if option.kind != Kind::Secret && option.check(value).is_err() {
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
        assert!(table.rows_for("fr").is_empty());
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
}
