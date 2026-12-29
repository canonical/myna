//! What each connected component says it can do, as the daemon publishes it
//! for Settings' Diagnostics (`Features` on the dictation bus).
//!
//! Drift between components is judged on what they say they do, never on
//! their version strings: a store backend runs another version than the
//! daemon by design. Versions are carried for the bug report only.

use serde::{Deserialize, Serialize};

use myna_core::capabilities::Capabilities;

/// The connected speech models and the speaker identification provider.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Features {
    #[serde(default)]
    pub speech: Vec<SpeechFeatures>,
    /// A speaker identification provider is connected.
    #[serde(default)]
    pub diarization: bool,
    /// The speech model a dictation uses when its setup names none and none
    /// is chosen in Settings: the one the daemon resolves now. `None` when
    /// it would refuse (several connected, no rule to pick) or none is.
    #[serde(default)]
    pub default_speech: Option<String>,
}

/// One connected speech model, as its `capabilities.query` answered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechFeatures {
    pub provider: String,
    /// It answered; when it did not, nothing below is known.
    #[serde(default)]
    pub answered: bool,
    /// The build that serves; `None` when it does not say.
    #[serde(default)]
    pub version: Option<String>,
    /// It sends timed segments when asked; `None` when it does not say.
    #[serde(default)]
    pub timestamps: Option<bool>,
    /// It takes the vocabulary.
    #[serde(default)]
    pub keywords: bool,
    /// It writes while the speaker talks, on the engine it runs on now;
    /// `None` when it does not say.
    #[serde(default)]
    pub streaming: Option<bool>,
    /// Where it runs now: `cpu`, `gpu` or `npu`; `None` when it does not say.
    #[serde(default)]
    pub device: Option<String>,
    /// Why it runs without the NPU it is set up for, in its own words.
    #[serde(default)]
    pub npu_refused: Option<String>,
}

impl SpeechFeatures {
    pub fn from_capabilities(provider: &str, caps: &Capabilities) -> Self {
        Self {
            provider: provider.to_owned(),
            answered: true,
            version: caps.version.clone(),
            timestamps: caps.timestamps,
            keywords: caps.keywords,
            streaming: caps.streaming,
            device: caps.device().map(str::to_owned),
            npu_refused: caps.npu_refused().map(str::to_owned),
        }
    }

    /// A model that did not answer.
    pub fn silent(provider: &str) -> Self {
        Self {
            provider: provider.to_owned(),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_says_what_it_does_and_which_build_serves() {
        let caps = Capabilities {
            keywords: true,
            timestamps: Some(true),
            version: Some("0.3.4".into()),
            streaming: Some(false),
            runtime: Some(
                [("device", "cpu"), ("npu_refused", "it is off")]
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .into(),
            ),
            ..Capabilities::default()
        };
        assert_eq!(
            SpeechFeatures::from_capabilities("myna-parakeet", &caps),
            SpeechFeatures {
                provider: "myna-parakeet".into(),
                answered: true,
                version: Some("0.3.4".into()),
                timestamps: Some(true),
                keywords: true,
                streaming: Some(false),
                device: Some("cpu".into()),
                npu_refused: Some("it is off".into()),
            }
        );
    }

    /// A model older than the field does not say, which is not "no".
    #[test]
    fn an_older_model_does_not_say() {
        let features = SpeechFeatures::from_capabilities("myna-parakeet", &Capabilities::default());
        assert_eq!((features.timestamps, features.version), (None, None));
        assert_eq!(features.streaming, None);
        assert_eq!((features.device, features.npu_refused), (None, None));
        assert!(features.answered);
        assert!(!SpeechFeatures::silent("myna-whisper").answered);
    }

    #[test]
    fn the_wire_form_round_trips_and_tolerates_missing_keys() {
        let features = Features {
            speech: vec![SpeechFeatures::silent("myna-whisper")],
            diarization: true,
            default_speech: Some("myna-whisper".into()),
        };
        let json = serde_json::to_string(&features).unwrap();
        assert_eq!(serde_json::from_str::<Features>(&json).unwrap(), features);
        let sparse: Features = serde_json::from_str(r#"{"speech": [{"provider": "x"}]}"#).unwrap();
        assert_eq!(sparse.speech[0], SpeechFeatures::silent("x"));
        assert!(!sparse.diarization);
        assert_eq!(sparse.default_speech, None);
    }
}
