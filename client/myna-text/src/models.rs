//! The models installed under a provider's model directories.
//!
//! Each model is a directory holding a `myna-text-model.json`: the model's
//! capability as the daemon will see it, the `kind` of runtime it needs
//! and whatever else that kind reads. Installing a component is all it
//! takes to offer a model; a kind this provider cannot run is skipped.

use std::path::{Path, PathBuf};

use myna_graphs::text_wire::Capability;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::provider::{Catalog, Model};

pub const MANIFEST: &str = "myna-text-model.json";
pub const TASKS: &str = "tasks.json";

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

/// What `dir` says the snap could serve: the tasks in its `tasks.json`
/// and, from each `<component>/myna-text-model.json`, the model that
/// installing the component offers. Unreadable parts are logged, not fatal.
pub fn catalog(dir: &Path) -> Catalog {
    let read = |path: &Path| std::fs::read_to_string(path).map_err(|e| e.to_string());
    let tasks = match read(&dir.join(TASKS))
        .and_then(|json| serde_json::from_str(&json).map_err(|e| e.to_string()))
    {
        Ok(tasks) => tasks,
        Err(e) => {
            myna_core::info_log!("text", "{TASKS}: {e}");
            Vec::new()
        }
    };
    let mut components: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flat_map(|entries| entries.flatten().map(|e| e.path()))
        .filter(|path| path.join(MANIFEST).is_file())
        .collect();
    components.sort();
    let models = components
        .into_iter()
        .filter_map(|path| {
            let component = path.file_name()?.to_string_lossy().into_owned();
            let manifest = read(&path.join(MANIFEST))
                .and_then(|json| serde_json::from_str::<Manifest>(&json).map_err(|e| e.to_string()))
                .map_err(|e| myna_core::info_log!("text", "{component}: not listed: {e}"))
                .ok()?;
            Some(Capability {
                install: Some(component),
                ..manifest.capability
            })
        })
        .collect();
    Catalog { tasks, models }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::tests::Shout;

    #[expect(
        clippy::needless_pass_by_value,
        reason = "matches model loader fn(&Path, Manifest) signature"
    )]
    fn shout(_: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
        let id = if manifest.get("loud")? == "yes" {
            "loud"
        } else {
            "quiet"
        };
        Ok(Box::new(Shout {
            id,
            warmed: std::sync::Arc::default(),
        }))
    }

    #[test]
    fn every_model_of_a_known_kind_is_found_and_the_rest_skipped() {
        let root = std::env::temp_dir().join(format!("myna-text-models-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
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

    #[test]
    fn the_catalog_names_each_model_by_its_component() {
        let root = std::env::temp_dir().join(format!("myna-text-catalog-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        for (dir, json) in [
            ("model-b", r#"{"kind":"k","id":"b","task":"text.shout"}"#),
            ("model-a", r#"{"kind":"k","id":"a","task":"text.shout"}"#),
            ("model-c", "{"),
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join(MANIFEST), json).unwrap();
        }
        let tasks = r#"[{"task":"text.shout","label":"Shout","description":"Louder."}]"#;
        std::fs::write(root.join(TASKS), tasks).unwrap();

        let catalog = catalog(&root);
        let listed: Vec<_> = catalog
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.install.as_deref()))
            .collect();
        assert_eq!(listed, [("a", Some("model-a")), ("b", Some("model-b"))]);
        assert_eq!(catalog.tasks[0].label, "Shout");
        assert_eq!(
            super::catalog(&root.join("absent")).models,
            <[Capability; 0]>::default()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
