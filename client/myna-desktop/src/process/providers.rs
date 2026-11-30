//! The text models connected providers serve, as implementations the
//! solver routes through.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use myna_core::text::{Class, Implementation, Tongue};
use myna_core::text_wire::Capability;

use super::wire;

/// The snaps whose text models are used. Any snap can declare a text role
/// on the shared plug; widening this list is a release.
pub const CURATED: [&str; 2] = ["myna-text", "myna-translation"];

const CAPABILITIES_WITHIN: Duration = Duration::from_secs(2);

/// One way a model runs: the socket, the model id and the parameters that
/// make it do what its implementation says.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub socket: PathBuf,
    pub id: String,
    pub task: String,
    pub params: BTreeMap<String, String>,
}

/// Every model connected providers serve; `implementations[i]` is what
/// `models[i]` does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    pub implementations: Vec<Implementation>,
    pub models: Vec<Model>,
    /// Each model as its provider declared it.
    pub capabilities: Vec<Capability>,
}

/// The sockets of the curated text providers connected under `dir`.
pub fn sockets(dir: &Path) -> Vec<PathBuf> {
    myna_orchestrator::backend::share::text_providers(dir)
        .into_iter()
        .filter(|p| p.snap_name.as_deref().is_some_and(|n| CURATED.contains(&n)))
        .map(|p| p.socket)
        .collect()
}

/// Ask each provider what it serves. One that does not answer, or answers
/// in another protocol, offers nothing.
pub async fn scan(sockets: &[PathBuf]) -> Catalog {
    let mut catalog = Catalog::default();
    for socket in sockets {
        match wire::capabilities(socket, CAPABILITIES_WITHIN).await {
            Ok(models) => models.iter().for_each(|cap| catalog.add(socket, cap)),
            Err(e) => myna_core::info_log!("process", "{}: {e}", socket.display()),
        }
    }
    catalog
}

impl Catalog {
    /// One implementation per language a model reads and, for one that
    /// changes it, per language or script it writes.
    pub fn add(&mut self, socket: &Path, cap: &Capability) {
        let Some(class) = Class::parse(&cap.class) else {
            myna_core::info_log!("process", "{}: class {:?} unknown", cap.id, cap.class);
            return;
        };
        self.capabilities.push(cap.clone());
        let covered = |key: &str| cap.covers.get(key).cloned().unwrap_or_default();
        for language in covered("language") {
            let targets = match class {
                Class::Edit => vec![language.clone()],
                _ => covered("to"),
            };
            for to in targets {
                let mut params = BTreeMap::from([("language".to_owned(), language.clone())]);
                if class != Class::Edit {
                    params.insert("to".into(), to.clone());
                }
                self.implementations.push(Implementation {
                    task: cap.task.clone(),
                    class,
                    accepts: Tongue::parse(&language),
                    produces: Tongue::parse(&to),
                    installed: true,
                    latency_ms: cap.latency_ms.unwrap_or(0),
                    quality: (cap.quality.unwrap_or(0.0).clamp(0.0, 1.0) * 1000.0) as u32,
                });
                self.models.push(Model {
                    socket: socket.to_owned(),
                    id: cap.id.clone(),
                    task: cap.task.clone(),
                    params,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(task: &str, class: &str, covers: &[(&str, &[&str])]) -> Capability {
        Capability {
            id: "m".into(),
            task: task.into(),
            class: class.into(),
            covers: covers
                .iter()
                .map(|(k, v)| ((*k).into(), v.iter().map(|s| (*s).into()).collect()))
                .collect(),
            latency_ms: Some(5),
            quality: Some(0.9),
            ..Default::default()
        }
    }

    #[test]
    fn a_model_becomes_one_implementation_per_language_and_target() {
        let mut catalog = Catalog::default();
        let socket = Path::new("/s");
        catalog.add(
            socket,
            &cap("text.cleanup", "edit", &[("language", &["en", "fr"])]),
        );
        catalog.add(
            socket,
            &cap(
                "text.script",
                "transcode",
                &[("language", &["zh"]), ("to", &["zh-Hans", "zh-Hant"])],
            ),
        );
        catalog.add(
            socket,
            &cap("text.shout", "rewrite", &[("language", &["en"])]),
        );
        let shown: Vec<String> = catalog
            .implementations
            .iter()
            .map(|i| format!("{} {}>{}", i.task, i.accepts, i.produces))
            .collect();
        assert_eq!(
            shown,
            [
                "text.cleanup en>en",
                "text.cleanup fr>fr",
                "text.script zh>zh-Hans",
                "text.script zh>zh-Hant"
            ]
        );
        assert_eq!(catalog.implementations[0].quality, 900);
        assert_eq!(catalog.models[3].params["to"], "zh-Hant");
        assert!(!catalog.models[0].params.contains_key("to"));
    }
}
