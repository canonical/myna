//! Service capabilities — what a backend can do, for client discovery (T24).
//! Rust mirror of Python `myna.core.capabilities`.
//!
//! A running server serves one model, so `models` reports the active one
//! rather than everything installable (model *selection* is out of band, via
//! the IE108/modelctl CLI).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::audio::AudioFormat;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    /// The active model id(s) the server serves (informational).
    #[serde(default)]
    pub models: Vec<String>,
    /// BCP-47-ish input language tags, or `["*"]` for "any language the
    /// multilingual model handles".
    #[serde(default = "default_languages")]
    pub languages: Vec<String>,
    /// The PCM formats the service accepts.
    #[serde(default = "default_input_formats")]
    pub input_formats: Vec<AudioFormat>,
    /// The model emits punctuation/capitalisation natively.
    #[serde(default)]
    pub punctuation: bool,
    /// The service can output a language different from the input.
    #[serde(default)]
    pub translation: bool,
    /// The service commits text while audio is still arriving. `None` means
    /// unknown: a server that predates the field.
    #[serde(default)]
    pub streaming: Option<bool>,
    /// The inference stack the backend runs on (library versions, device or
    /// execution provider), for benchmark provenance. `None` from a server
    /// that predates the field.
    #[serde(default)]
    pub runtime: Option<BTreeMap<String, String>>,
    /// The backend biases recognition toward `SessionConfig::keywords`
    /// entries rather than merely accepting and ignoring them.
    #[serde(default)]
    pub keywords: bool,
    /// What each pair of a server that offers several holds, by the pair's
    /// model id. `None` from a server with one pair, or one that predates it.
    #[serde(default)]
    pub memory: Option<BTreeMap<String, PairMemory>>,
    /// What the machine has free: `ram` and `vram` in bytes, a key left out
    /// when the host cannot say.
    #[serde(default)]
    pub memory_free: Option<BTreeMap<String, u64>>,
    /// The backend sends timed segments when a session asks for
    /// `timestamp_granularity`, which speaker labels need. `None` means it
    /// does not say: a server that predates the field.
    #[serde(default)]
    pub timestamps: Option<bool>,
    /// The build of the running server, its snap's version. `None` outside
    /// a snap, or from a server that predates the field.
    #[serde(default)]
    pub version: Option<String>,
}

impl Capabilities {
    /// Where the model runs, `cpu`, `gpu` or `npu`, from what its runtime
    /// reports; `None` when that names none of them.
    pub fn device(&self) -> Option<&'static str> {
        let runtime = self.runtime.as_ref()?;
        match runtime
            .get("device")
            .or_else(|| runtime.get("execution_provider"))?
            .as_str()
        {
            "npu" | "QNNExecutionProvider" => Some("npu"),
            "cuda" | "CUDAExecutionProvider" => Some("gpu"),
            "cpu" | "CPUExecutionProvider" => Some("cpu"),
            _ => None,
        }
    }

    /// Why a server set up for the NPU runs without it, in its own words.
    pub fn npu_refused(&self) -> Option<&str> {
        self.runtime
            .as_ref()?
            .get("npu_refused")
            .map(String::as_str)
    }
}

/// What one loaded copy of a (model, engine) pair holds, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairMemory {
    #[serde(default)]
    pub ram: u64,
    #[serde(default)]
    pub vram: u64,
    /// A copy is in memory now, so choosing it costs nothing more.
    #[serde(default)]
    pub loaded: bool,
}

fn default_languages() -> Vec<String> {
    vec!["*".into()]
}

fn default_input_formats() -> Vec<AudioFormat> {
    vec![AudioFormat::default()]
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            models: Vec::new(),
            languages: default_languages(),
            input_formats: default_input_formats(),
            punctuation: false,
            translation: false,
            streaming: None,
            runtime: None,
            keywords: false,
            memory: None,
            memory_free: None,
            timestamps: None,
            version: None,
        }
    }
}

/// The engines a server offers for its model: the `@cpu`/`@gpu` suffixes of
/// `models`, in the order listed (the snap's own choice first). A server with
/// one pair lists its bare model id and offers no choice, so this is empty.
pub fn engines_offered(models: &[String]) -> Vec<String> {
    let mut engines: Vec<String> = Vec::new();
    for model in models {
        if let Some((_, engine)) = model.rsplit_once('@')
            && matches!(engine, "cpu" | "gpu")
            && !engines.iter().any(|e| e == engine)
        {
            engines.push(engine.to_owned());
        }
    }
    engines
}

/// The model string that names `engine`, as `transcription.model` carries it.
pub fn pair_for_engine<'a>(models: &'a [String], engine: &str) -> Option<&'a str> {
    models
        .iter()
        .find(|model| model.rsplit_once('@').is_some_and(|(_, e)| e == engine))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn list(models: &[&str]) -> Vec<String> {
        models.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_bare_model_offers_no_engine_to_choose() {
        assert_eq!(
            engines_offered(&list(&["whisper-model-base"])),
            <[String; 0]>::default()
        );
        assert_eq!(pair_for_engine(&list(&["whisper-model-base"]), "gpu"), None);
    }

    #[test]
    fn pairs_offer_their_engines_in_the_servers_order() {
        let models = list(&["whisper-model-base@gpu", "whisper-model-base@cpu"]);
        assert_eq!(engines_offered(&models), ["gpu", "cpu"]);
        assert_eq!(
            pair_for_engine(&models, "cpu"),
            Some("whisper-model-base@cpu")
        );
        assert_eq!(pair_for_engine(&models, "tpu"), None);
    }

    #[test]
    fn an_at_sign_inside_a_model_id_is_no_engine() {
        assert_eq!(
            engines_offered(&list(&["org@rev/model", "x@tpu"])),
            <[String; 0]>::default()
        );
    }

    fn golden(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    fn wire(v: &impl Serialize) -> Value {
        serde_json::to_value(v).unwrap()
    }

    #[test]
    fn defaults_are_conservative() {
        let caps = Capabilities::default();
        assert_eq!(caps.languages, vec!["*".to_string()]);
        assert_eq!(caps.input_formats, vec![AudioFormat::default()]);
        assert!(!caps.punctuation);
        assert!(!caps.translation);
        assert_eq!(caps.streaming, None);
        assert!(!caps.keywords);
        assert_eq!(caps.timestamps, None);
        assert_eq!(caps.version, None);
    }

    #[test]
    fn a_server_predating_streaming_parses_as_unknown() {
        let caps: Capabilities = serde_json::from_value(golden(
            r#"{"models": ["whisper-small"], "languages": ["*"],
                "input_formats": [{"sample_rate_hz": 16000, "channels": 1, "sample_width_bytes": 2}],
                "punctuation": true, "translation": false}"#,
        ))
        .unwrap();
        assert_eq!(caps.streaming, None);
        assert!(caps.punctuation);
    }

    #[test]
    fn unknown_streaming_matches_python_none() {
        assert_eq!(wire(&Capabilities::default())["streaming"], Value::Null);
    }

    #[test]
    fn wire_shape_matches_python() {
        let caps = Capabilities {
            models: vec!["whisper-small".into()],
            languages: vec!["*".into()],
            input_formats: vec![AudioFormat::default()],
            punctuation: true,
            translation: false,
            streaming: Some(true),
            runtime: None,
            keywords: true,
            memory: None,
            memory_free: None,
            timestamps: Some(true),
            version: Some("0.3.4".into()),
        };
        assert_eq!(
            wire(&caps),
            golden(
                r#"{"models": ["whisper-small"], "languages": ["*"],
                    "input_formats": [{"sample_rate_hz": 16000, "channels": 1, "sample_width_bytes": 2}],
                    "punctuation": true, "translation": false, "streaming": true,
                    "runtime": null, "keywords": true,
                    "memory": null, "memory_free": null,
                    "timestamps": true, "version": "0.3.4"}"#
            )
        );
    }

    #[test]
    fn the_runtime_says_where_the_model_runs_and_why_not_on_the_npu() {
        let on = |runtime: &[(&str, &str)]| Capabilities {
            runtime: Some(
                runtime
                    .iter()
                    .map(|&(key, value)| (key.to_owned(), value.to_owned()))
                    .collect(),
            ),
            ..Capabilities::default()
        };
        for (key, value, device) in [
            ("device", "npu", Some("npu")),
            ("device", "cuda", Some("gpu")),
            ("device", "auto", None),
            ("execution_provider", "QNNExecutionProvider", Some("npu")),
            ("execution_provider", "CUDAExecutionProvider", Some("gpu")),
            ("execution_provider", "CPUExecutionProvider", Some("cpu")),
            ("onnxruntime", "1.27.0", None),
        ] {
            assert_eq!(on(&[(key, value)]).device(), device, "{key} {value}");
        }
        let refused = on(&[("device", "cpu"), ("npu_refused", "it is off")]);
        assert_eq!(refused.device(), Some("cpu"));
        assert_eq!(refused.npu_refused(), Some("it is off"));
        assert_eq!(on(&[]).npu_refused(), None);
        assert_eq!(Capabilities::default().device(), None);
        assert_eq!(Capabilities::default().npu_refused(), None);
    }

    #[test]
    fn runtime_decodes_and_a_server_predating_it_is_unknown() {
        let caps: Capabilities = serde_json::from_value(golden(
            r#"{"models": ["parakeet-tdt"], "runtime": {"onnxruntime": "1.23.0"}}"#,
        ))
        .unwrap();
        assert_eq!(
            caps.runtime,
            Some([("onnxruntime".to_string(), "1.23.0".to_string())].into())
        );
        let old: Capabilities = serde_json::from_value(golden(r#"{"models": []}"#)).unwrap();
        assert_eq!(old.runtime, None);
    }

    #[test]
    fn memory_decodes_and_an_older_server_reports_none() {
        let caps: Capabilities = serde_json::from_value(golden(
            r#"{"models": ["w@gpu", "w@cpu"],
                "memory": {"w@gpu": {"ram": 10, "vram": 20, "loaded": true}, "w@cpu": {"ram": 5, "vram": 0, "loaded": false}},
                "memory_free": {"ram": 100}}"#,
        ))
        .unwrap();
        let memory = caps.memory.unwrap();
        assert_eq!(
            memory["w@gpu"],
            PairMemory {
                ram: 10,
                vram: 20,
                loaded: true
            }
        );
        assert_eq!(caps.memory_free.unwrap()["ram"], 100);
        let old: Capabilities = serde_json::from_value(golden(r#"{"models": []}"#)).unwrap();
        assert_eq!((old.memory, old.memory_free), (None, None));
    }

    /// A store backend older than the fields says neither, which is not
    /// the same as saying no.
    #[test]
    fn a_server_predating_timestamps_and_version_says_neither() {
        let old: Capabilities =
            serde_json::from_value(golden(r#"{"models": ["parakeet-tdt"]}"#)).unwrap();
        assert_eq!((old.timestamps, old.version), (None, None));
        let new: Capabilities = serde_json::from_value(golden(
            r#"{"models": ["parakeet-tdt"], "timestamps": false, "version": "0.3.4"}"#,
        ))
        .unwrap();
        assert_eq!(new.timestamps, Some(false));
        assert_eq!(new.version.as_deref(), Some("0.3.4"));
    }

    #[test]
    fn round_trip() {
        let caps = Capabilities {
            models: vec!["parakeet-tdt".into()],
            streaming: Some(false),
            ..Capabilities::default()
        };
        let decoded: Capabilities = serde_json::from_value(wire(&caps)).unwrap();
        assert_eq!(decoded, caps);
    }
}
