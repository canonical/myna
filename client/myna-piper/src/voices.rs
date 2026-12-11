//! The installed voices: each is a Piper graph `<id>.onnx` with its
//! `<id>.onnx.json` beside it, in a component of its own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use myna_core::voice_wire::Voice;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Config {
    pub audio: Audio,
    pub espeak: EspeakConfig,
    pub language: Language,
    pub dataset: String,
    #[serde(default)]
    pub inference: Inference,
    pub phoneme_id_map: BTreeMap<String, Vec<i64>>,
    #[serde(default = "one")]
    pub num_speakers: u32,
    #[serde(default)]
    pub vowel_clusters: Vec<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct Audio {
    pub sample_rate: u32,
}

#[derive(Debug, Deserialize)]
pub struct EspeakConfig {
    pub voice: String,
}

#[derive(Debug, Deserialize)]
pub struct Language {
    pub code: String,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Inference {
    pub noise_scale: f32,
    pub length_scale: f32,
    pub noise_w: f32,
}

impl Default for Inference {
    fn default() -> Self {
        Self {
            noise_scale: 0.667,
            length_scale: 1.0,
            noise_w: 0.8,
        }
    }
}

fn one() -> u32 {
    1
}

#[derive(Debug)]
pub struct Installed {
    pub voice: Voice,
    pub model: PathBuf,
    pub config: Config,
}

/// The voices in `roots` and in their directories, in id order. One whose
/// description cannot be read is logged and left out.
pub fn scan(roots: &[PathBuf]) -> Vec<Installed> {
    let mut found = Vec::new();
    for dir in roots.iter().flat_map(|root| entries(root)) {
        if dir.is_dir() {
            found.extend(entries(&dir).into_iter().filter_map(read));
        }
    }
    found.extend(roots.iter().flat_map(|root| entries(root)).filter_map(read));
    found.sort_by(|a, b| a.voice.id.cmp(&b.voice.id));
    found.dedup_by(|a, b| a.voice.id == b.voice.id);
    found
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |entries| entries.flatten().map(|entry| entry.path()).collect(),
    )
}

/// The voice of `model`, when it is a graph with a description beside it.
fn read(model: PathBuf) -> Option<Installed> {
    let id = model
        .file_name()?
        .to_str()?
        .strip_suffix(".onnx")?
        .to_owned();
    let description = model.with_extension("onnx.json");
    if !description.is_file() {
        return None;
    }
    let config: Config = match std::fs::read(&description)
        .map_err(|e| e.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
    {
        Ok(config) => config,
        Err(e) => {
            myna_core::info_log!("piper", "{}: {e}", description.display());
            return None;
        }
    };
    let mut name = config.dataset.chars();
    let name = name
        .next()
        .map(|first| first.to_uppercase().chain(name).collect())
        .unwrap_or_else(|| id.clone());
    Some(Installed {
        voice: Voice {
            language: config.language.code.replace('_', "-"),
            name,
            id,
        },
        model,
        config,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A component directory holding the description and an empty graph.
    pub(crate) fn component(root: &Path, id: &str, language: &str) {
        let dir = root.join(format!("voice-{id}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.onnx")), "").unwrap();
        let config = format!(
            r#"{{"audio":{{"sample_rate":22050}},"espeak":{{"voice":"es"}},
                "language":{{"code":"{language}"}},"dataset":"davefx",
                "phoneme_id_map":{{"_":[0],"^":[1],"$":[2],"a":[14]}}}}"#
        );
        std::fs::write(dir.join(format!("{id}.onnx.json")), config).unwrap();
    }

    pub(crate) fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-piper-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn each_component_with_a_graph_is_a_voice() {
        let root = scratch("scan");
        component(&root, "es_ES-b", "es_ES");
        component(&root, "en_US-a", "en_US");
        component(&root, "gone", "en_US");
        std::fs::remove_file(root.join("voice-gone/gone.onnx")).unwrap();
        std::fs::write(root.join("stray.onnx"), "").unwrap();
        let found = scan(std::slice::from_ref(&root));
        let voices: Vec<_> = found.iter().map(|i| i.voice.clone()).collect();
        assert_eq!(
            voices
                .iter()
                .map(|v| (v.id.as_str(), v.language.as_str(), v.name.as_str()))
                .collect::<Vec<_>>(),
            [
                ("en_US-a", "en-US", "Davefx"),
                ("es_ES-b", "es-ES", "Davefx")
            ]
        );
        assert!(scan(&[root.join("missing")]).is_empty());
    }
}
