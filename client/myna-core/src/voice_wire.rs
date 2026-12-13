//! `myna-voice-v1`: what the daemon and a voice snap say to each other, one
//! request per connection to the provider's Unix socket.
//!
//! The request is one JSON line. `voices` is answered by one [`Voices`]
//! line. `speak` is answered by [`Line`]s: `rate` once the voice is ready,
//! then `samples` followed by that many mono signed 16-bit little-endian
//! samples for each sentence, then `done`. An `error` line ends either; a
//! connection that closes before `done` cut the speech short.

use serde::{Deserialize, Serialize};

pub const PROTOCOL: &str = "myna-voice-v1";

/// The voice snaps Myna takes voices from.
pub const CURATED: [&str; 1] = ["myna-piper"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Request {
    Voices,
    /// `speed` is how much faster than the voice's own pace to read, 1 when
    /// absent. A provider from before the field ignores it and reads at the
    /// voice's pace, so the protocol keeps its name.
    Speak {
        voice: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<f32>,
    },
}

/// An installed voice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voice {
    pub id: String,
    /// The language it reads, as a tag such as `en-US`.
    pub language: String,
    /// What the user is shown.
    pub name: String,
}

impl Voice {
    /// Whether it reads `language`, a bare code such as `en`.
    pub fn reads(&self, language: &str) -> bool {
        let own = self.language.split(['-', '_']).next().unwrap_or_default();
        own.eq_ignore_ascii_case(language)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voices {
    pub protocol: String,
    pub voices: Vec<Voice>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Line {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub samples: Option<usize>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The voice that reads text in `language`: the `chosen` one when it reads
/// that language, else the first that does, in id order. A voice is never
/// given another language's text. With no language known, `chosen` or the
/// first of all.
pub fn pick<'a>(
    voices: &'a [Voice],
    language: Option<&str>,
    chosen: Option<&str>,
) -> Option<&'a Voice> {
    let fits = |voice: &&Voice| language.is_none_or(|l| voice.reads(l));
    let mut fitting: Vec<&Voice> = voices.iter().filter(fits).collect();
    fitting.sort_by(|a, b| a.id.cmp(&b.id));
    fitting
        .iter()
        .find(|v| Some(v.id.as_str()) == chosen)
        .or_else(|| fitting.first())
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voices() -> Vec<Voice> {
        [
            ("es_ES-davefx-medium", "es-ES"),
            ("en_US-norman-medium", "en-US"),
            ("en_US-ljspeech-medium", "en-US"),
        ]
        .map(|(id, language)| Voice {
            id: id.into(),
            language: language.into(),
            name: id.into(),
        })
        .into()
    }

    fn picked(language: Option<&str>, chosen: Option<&str>) -> Option<String> {
        pick(&voices(), language, chosen).map(|v| v.id.clone())
    }

    #[test]
    fn the_chosen_voice_reads_its_own_language_only() {
        let norman = Some("en_US-norman-medium");
        assert_eq!(picked(Some("en"), norman).as_deref(), norman);
        assert_eq!(picked(None, norman).as_deref(), norman);
        assert_eq!(
            picked(Some("es"), norman).as_deref(),
            Some("es_ES-davefx-medium")
        );
        assert_eq!(picked(Some("fr"), norman), None);
    }

    #[test]
    fn automatic_takes_the_first_of_the_language() {
        for chosen in [None, Some("gone")] {
            assert_eq!(
                picked(Some("EN"), chosen).as_deref(),
                Some("en_US-ljspeech-medium")
            );
        }
        assert_eq!(pick(&[], Some("en"), None), None);
    }

    #[test]
    fn the_lines_say_only_what_they_carry() {
        let speak = Request::Speak {
            voice: "v".into(),
            text: "Hi.".into(),
            speed: None,
        };
        assert_eq!(
            serde_json::to_string(&speak).unwrap(),
            r#"{"op":"speak","voice":"v","text":"Hi."}"#
        );
        let fast = Request::Speak {
            voice: "v".into(),
            text: "Hi.".into(),
            speed: Some(1.5),
        };
        assert_eq!(
            serde_json::to_string(&fast).unwrap(),
            r#"{"op":"speak","voice":"v","text":"Hi.","speed":1.5}"#
        );
        let old: Request =
            serde_json::from_str(r#"{"op":"speak","voice":"v","text":"Hi."}"#).unwrap();
        assert!(matches!(old, Request::Speak { speed: None, .. }));
        assert_eq!(
            serde_json::to_string(&Request::Voices).unwrap(),
            r#"{"op":"voices"}"#
        );
        let line = Line {
            samples: Some(3),
            ..Line::default()
        };
        assert_eq!(serde_json::to_string(&line).unwrap(), r#"{"samples":3}"#);
        let done: Line = serde_json::from_str(r#"{"done":true}"#).unwrap();
        assert!(done.done && done.error.is_none());
    }
}
