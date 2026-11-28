//! The models installed under a provider's model directories.
//!
//! Each model is a directory holding a `myna-text-model.json`: the model's
//! capability as the daemon will see it, the `kind` of runtime it needs
//! and whatever else that kind reads. Installing a component is all it
//! takes to offer a model; a kind this provider cannot run is skipped.

use std::path::{Path, PathBuf};

use myna_core::text_wire::Capability;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::provider::Model;

pub const MANIFEST: &str = "myna-text-model.json";

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub kind: String,
    #[serde(flatten)]
    pub capability: Capability,
    /// The keys only the kind reads.
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl Manifest {
    /// A kind-specific key, as a string.
    pub fn get(&self, key: &str) -> Result<&str, String> {
        self.rest
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("no {key}"))
    }
}

/// Builds the model a manifest describes in its directory, or says why it
/// cannot.
pub type Build = fn(&Path, Manifest) -> Result<Box<dyn Model>, String>;

/// The models of every model directory under `roots` whose kind is in
/// `kinds`, in order. One that cannot be read or built is logged by name.
pub fn scan(roots: &[PathBuf], kinds: &[(&str, Build)]) -> Vec<Box<dyn Model>> {
    let mut dirs: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flat_map(|entries| entries.flatten().map(|e| e.path()))
        .filter(|dir| dir.join(MANIFEST).is_file())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .filter_map(|dir| {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            let built = std::fs::read_to_string(dir.join(MANIFEST))
                .map_err(|e| e.to_string())
                .and_then(|json| serde_json::from_str::<Manifest>(&json).map_err(|e| e.to_string()))
                .and_then(|manifest| {
                    let build = kinds.iter().find(|(kind, _)| *kind == manifest.kind);
                    let (_, build) = build.ok_or(format!("unknown kind {:?}", manifest.kind))?;
                    build(&dir, manifest)
                });
            built
                .map_err(|e| myna_core::info_log!("text", "{name}: not offered: {e}"))
                .ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::tests::Shout;

    fn shout(_: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
        let id = if manifest.get("loud")? == "yes" {
            "loud"
        } else {
            "quiet"
        };
        Ok(Box::new(Shout {
            id,
            warmed: Default::default(),
        }))
    }

    #[test]
    fn every_model_of_a_known_kind_is_found_and_the_rest_skipped() {
        let root = std::env::temp_dir().join(format!("myna-text-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let manifest = |dir: &str, json: &str| {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join(MANIFEST), json).unwrap();
        };
        let head = r#""id":"m","task":"text.shout","class":"edit","covers":{"language":["en"]}"#;
        manifest("b", &format!(r#"{{"kind":"shout",{head},"loud":"yes"}}"#));
        manifest("a", &format!(r#"{{"kind":"shout",{head},"loud":"no"}}"#));
        manifest("c", &format!(r#"{{"kind":"whistle",{head}}}"#));
        manifest("d", &format!(r#"{{"kind":"shout",{head}}}"#));
        manifest("e", "{");
        std::fs::create_dir_all(root.join("f")).unwrap();

        let found = scan(&[root.clone(), root.join("absent")], &[("shout", shout)]);
        let ids: Vec<String> = found.iter().map(|m| m.capability().id).collect();
        assert_eq!(ids, ["quiet", "loud"]);

        let parsed: Manifest =
            serde_json::from_str(&format!(r#"{{"kind":"shout",{head},"tau":0.9}}"#)).unwrap();
        assert_eq!(parsed.capability.covers["language"], ["en"]);
        assert!(!parsed.rest.contains_key("id"));
        assert_eq!(parsed.rest["tau"], 0.9);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
