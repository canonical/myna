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
    },
    Run {
        model: String,
        task: String,
        #[serde(default)]
        params: BTreeMap<String, String>,
        text: String,
        deadline_ms: u64,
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
    pub snap: String,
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
}

/// What a step does, shown as text before and after it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Example {
    pub before: String,
    pub after: String,
}

/// One model of a provider, as its manifest declares it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Capability {
    pub id: String,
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
}

/// The reply to `warm` and `run`: the text, or why there is none.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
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
            text: "say \"hi\"\n".into(),
            deadline_ms: 9,
        };
        let line = serde_json::to_string(&run).unwrap();
        assert!(line.starts_with(r#"{"op":"run","#));
        assert_eq!(serde_json::from_str::<Call>(&line).unwrap(), run);
        assert_eq!(
            serde_json::from_str::<Call>(r#"{"op":"capabilities"}"#).unwrap(),
            Call::Capabilities
        );
        assert_eq!(serde_json::to_string(&Reply::default()).unwrap(), "{}");
    }
}
