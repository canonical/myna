//! `myna-text-v1`: the messages a text model provider and the daemon
//! exchange, one JSON object per line each way over the provider's Unix
//! socket. The daemon picks the model by an id from the provider's own
//! capabilities; the provider only runs it. A refusal's reason may quote
//! the dictation, so neither side logs it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const PROTOCOL: &str = "myna-text-v1";

/// What the daemon asks of a provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Call {
    Capabilities,
    /// Load `model` so the first `run` does not pay for it.
    Warm {
        model: String,
        task: String,
        #[serde(default)]
        params: BTreeMap<String, String>,
        /// The step's own settings, handed on unchanged.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        options: BTreeMap<String, String>,
    },
    Run {
        model: String,
        task: String,
        #[serde(default)]
        params: BTreeMap<String, String>,
        /// The step's own settings, handed on unchanged.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        options: BTreeMap<String, String>,
        text: String,
        deadline_ms: u64,
        /// The daemon takes `progress` lines before the final reply.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        progress: bool,
    },
}

/// The reply to `capabilities`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Capabilities {
    pub protocol: String,
    #[serde(default)]
    pub models: Vec<Capability>,
    #[serde(default)]
    pub tasks: Vec<Task>,
}

/// What one connected provider serves, as the daemon publishes it in
/// `TextModels`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Served {
    pub provider: String,
    #[serde(default)]
    pub models: Vec<Capability>,
    #[serde(default)]
    pub tasks: Vec<Task>,
}

/// How a task reads to the user, in English: the provider is the only one
/// that knows its tasks.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Task {
    pub task: String,
    pub label: String,
    pub description: String,
    /// The heading the step is offered under; one Settings does not know
    /// reads as "Other".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<Example>,
    /// The step fires only on the marks a speech model writes at the edges
    /// of a spoken command, so a model that writes none is not offered it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_marked_commands: bool,
    /// What the user may tune on this step, declared in data: Settings draws
    /// one page from it and names no step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<crate::step_options::OptionSpec>,
}

/// What a step does, shown as text before and after it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Example {
    pub before: String,
    pub after: String,
}

/// One model of a provider, as its manifest declares it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Capability {
    pub id: String,
    /// What the model is called to the user, in English; none reads as `id`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub task: String,
    /// `edit`, `translate` or `transcode`; a class this client does not
    /// know leaves the model unused.
    #[serde(default)]
    pub class: String,
    /// The values each parameter may take: `language` the text it reads,
    /// `to` what it writes.
    #[serde(default)]
    pub covers: BTreeMap<String, Vec<String>>,
    pub latency_ms: Option<u32>,
    /// 0 to 1, the provider's own estimate.
    pub quality: Option<f64>,
    /// The component to install for this model to run; none once it is
    /// installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<String>,
    /// How long a run may take, for a step that thinks for minutes; none
    /// leaves it the daemon's short default. The daemon caps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_ms: Option<u64>,
}

/// What a running step says about itself: a `Reply` line with only this is
/// not the end, more lines follow. It never carries dictated text.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StepProgress {
    /// What it is doing, in words the user reads and a screen reader says
    /// ("Thinking", "Waiting for your approval").
    #[serde(default)]
    pub status: String,
    /// 0 to 100, when it knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
}

/// The reply to `warm` and `run`: the text, or why there is none. A `run`
/// the daemon asked `progress` of may first send any number of lines with
/// only `progress`.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Spoken command phrases that fired while producing `text`, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fired: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<StepProgress>,
}

impl Reply {
    /// Whether this line ends the call.
    pub fn is_final(&self) -> bool {
        self.progress.is_none() || self.text.is_some() || self.error.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_reads_back_as_it_was_written() {
        let run = Call::Run {
            model: "m".into(),
            task: "text.cleanup".into(),
            params: BTreeMap::from([("language".into(), "en".into())]),
            options: BTreeMap::from([("tau".into(), "0.8".into())]),
            text: "say \"hi\"\n".into(),
            deadline_ms: 9,
            progress: false,
        };
        let line = serde_json::to_string(&run).unwrap();
        assert!(line.starts_with(r#"{"op":"run","#));
        assert_eq!(serde_json::from_str::<Call>(&line).unwrap(), run);
        assert_eq!(
            serde_json::from_str::<Call>(r#"{"op":"capabilities"}"#).unwrap(),
            Call::Capabilities
        );
        assert_eq!(serde_json::to_string(&Reply::default()).unwrap(), "{}");
        assert!(!line.contains("progress"));
    }

    #[test]
    fn only_a_line_with_nothing_but_progress_is_not_the_end() {
        let said = |line: &str| serde_json::from_str::<Reply>(line).unwrap().is_final();
        assert!(!said(r#"{"progress":{"status":"Thinking","percent":10}}"#));
        assert!(said(r#"{"text":"done"}"#));
        assert!(said(r#"{"error":"no"}"#));
        assert!(said("{}"));
        assert!(said(r#"{"progress":{"status":"x"},"text":"done"}"#));
    }

    #[test]
    fn a_provider_that_predates_progress_still_reads() {
        let run = r#"{"op":"run","model":"m","task":"t","text":"x","deadline_ms":1}"#;
        let Call::Run { progress, .. } = serde_json::from_str(run).unwrap() else {
            panic!("a run");
        };
        assert!(!progress);
        let cap: Capability = serde_json::from_str(r#"{"id":"m","task":"t"}"#).unwrap();
        assert_eq!(cap.budget_ms, None);
    }

    #[test]
    fn fired_commands_round_trip_and_are_omitted_when_empty() {
        let plain = Reply {
            text: Some("Hi.".into()),
            ..Default::default()
        };
        let plain_json = serde_json::to_string(&plain).unwrap();
        assert_eq!(plain_json, r#"{"text":"Hi."}"#);
        assert_eq!(serde_json::from_str::<Reply>(&plain_json).unwrap(), plain);

        let with_fired = Reply {
            text: Some("Hi\n".into()),
            fired: vec!["new line".into()],
            ..Default::default()
        };
        let fired_json = serde_json::to_string(&with_fired).unwrap();
        assert_eq!(fired_json, r#"{"text":"Hi\n","fired":["new line"]}"#);
        assert_eq!(
            serde_json::from_str::<Reply>(&fired_json).unwrap(),
            with_fired
        );
    }
}
