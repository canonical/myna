//! The subcommand framework: argument handling, the `--json` envelope and
//! exit codes every subcommand shares. The contract it implements is
//! documented in `.kb/cli-contract.md`.

use std::future::Future;
use std::pin::Pin;

use serde_json::{Map, Value, json};

/// The version of the `--json` contract. Bumped only by a change that breaks
/// a reader; fields are added without one.
pub(crate) const SCHEMA_VERSION: u32 = 1;

/// What a subcommand answers: the text for a person, and the fields of the
/// `--json` object. Both describe the same facts.
#[derive(Debug)]
pub(crate) struct Report {
    pub(crate) text: String,
    pub(crate) data: Map<String, Value>,
}

impl Report {
    pub(crate) fn new(text: impl Into<String>, data: Value) -> Self {
        let Value::Object(data) = data else {
            unreachable!("a report's data is a JSON object");
        };
        Self {
            text: text.into(),
            data,
        }
    }
}

/// Why a subcommand failed. Usage errors exit 2, the rest exit 1.
#[derive(Debug)]
pub(crate) enum Failure {
    Usage(String),
    Failed { code: &'static str, message: String },
}

impl Failure {
    pub(crate) fn failed(code: &'static str, message: impl Into<String>) -> Self {
        Self::Failed {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => 2,
            Self::Failed { .. } => 1,
        }
    }

    fn parts(&self) -> (&str, &str) {
        match self {
            Self::Usage(message) => ("usage", message),
            Self::Failed { code, message } => (code, message),
        }
    }

    pub(crate) fn message(&self) -> &str {
        self.parts().1
    }
}

pub(crate) type Outcome = Result<Report, Failure>;
pub(crate) type Run = for<'a> fn(&'a mut Args) -> Pin<Box<dyn Future<Output = Outcome> + 'a>>;

/// One entry of the subcommand table. A new subcommand is a module and a row
/// in `COMMANDS` in `main.rs`.
pub(crate) struct Command {
    pub(crate) name: &'static str,
    pub(crate) summary: &'static str,
    pub(crate) usage: &'static str,
    pub(crate) run: Run,
}

/// The arguments after the subcommand name, consumed by the flags a
/// subcommand knows; what is left must be positional.
#[derive(Debug)]
pub(crate) struct Args {
    rest: Vec<String>,
    /// `--json` was given: streaming commands print envelope lines, not text.
    pub(crate) json: bool,
}

impl Args {
    pub(crate) fn new(rest: Vec<String>) -> Self {
        Self { rest, json: false }
    }

    pub(crate) fn flag(&mut self, name: &str) -> bool {
        let before = self.rest.len();
        self.rest.retain(|arg| arg != name);
        self.rest.len() != before
    }

    /// `--name value` or `--name=value`, repeatable.
    pub(crate) fn values(&mut self, name: &str) -> Result<Vec<String>, Failure> {
        let prefix = format!("{name}=");
        let mut found = Vec::new();
        let mut kept = Vec::new();
        let mut it = std::mem::take(&mut self.rest).into_iter();
        while let Some(arg) = it.next() {
            if arg == name {
                let value = it
                    .next()
                    .ok_or_else(|| Failure::Usage(format!("{name} needs a value")))?;
                found.push(value);
            } else if let Some(value) = arg.strip_prefix(&prefix) {
                found.push(value.to_owned());
            } else {
                kept.push(arg);
            }
        }
        self.rest = kept;
        Ok(found)
    }

    /// The remaining arguments, which must not be flags.
    pub(crate) fn positionals(&mut self) -> Result<Vec<String>, Failure> {
        let rest = std::mem::take(&mut self.rest);
        match rest.iter().find(|arg| arg.starts_with('-') && *arg != "-") {
            Some(flag) => Err(Failure::Usage(format!("unknown option {flag}"))),
            None => Ok(rest),
        }
    }
}

/// Append `line` and a newline.
pub(crate) fn push_line(buf: &mut String, line: impl std::fmt::Display) {
    buf.push_str(&line.to_string());
    buf.push('\n');
}

pub(crate) fn json_object(command: &str, report: &Report) -> Value {
    let mut object = Map::new();
    object.insert("schema_version".into(), json!(SCHEMA_VERSION));
    object.insert("command".into(), json!(command));
    object.extend(report.data.clone());
    Value::Object(object)
}

pub(crate) fn json_error(command: &str, failure: &Failure) -> Value {
    let (code, message) = failure.parts();
    json!({
        "schema_version": SCHEMA_VERSION,
        "command": command,
        "error": {"code": code, "message": message},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Args {
        Args::new(list.iter().map(|s| (*s).to_owned()).collect())
    }

    #[test]
    fn values_take_both_spellings_and_leave_the_rest() {
        let mut a = args(&["x", "--dir", "a", "--dir=b", "y"]);
        assert_eq!(a.values("--dir").unwrap(), ["a", "b"]);
        assert_eq!(a.positionals().unwrap(), ["x", "y"]);
    }

    #[test]
    fn a_value_flag_without_a_value_is_usage() {
        assert!(matches!(
            args(&["--dir"]).values("--dir"),
            Err(Failure::Usage(_))
        ));
    }

    #[test]
    fn leftover_flags_are_unknown_options() {
        assert!(args(&["--nope"]).positionals().is_err());
    }

    #[test]
    fn the_envelope_leads_with_version_and_command() {
        let report = Report::new("hi", json!({"a": 1}));
        let object = json_object("config.get", &report);
        assert_eq!(object["schema_version"], 1);
        assert_eq!(object["command"], "config.get");
        assert_eq!(object["a"], 1);
    }
}
