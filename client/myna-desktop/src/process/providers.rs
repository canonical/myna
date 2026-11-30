//! The text models connected providers serve, as implementations the
//! solver routes through.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use myna_core::text::{Class, Implementation, Tongue};
use myna_core::text_wire::{Capabilities, Capability, Served};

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

/// Every model connected providers serve, installed or not;
/// `implementations[i]` is what `models[i]` does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    pub implementations: Vec<Implementation>,
    pub models: Vec<Model>,
    /// Each provider's reply, as it declared it.
    pub served: Vec<Served>,
}

/// A connected text provider.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub snap: String,
    pub socket: PathBuf,
}

/// The curated text providers connected under `dir`.
pub fn sources(dir: &Path) -> Vec<Source> {
    myna_orchestrator::backend::share::text_providers(dir)
        .into_iter()
        .filter_map(|p| {
            let snap = p.snap_name.filter(|n| CURATED.contains(&n.as_str()))?;
            Some(Source {
                snap,
                socket: p.socket,
            })
        })
        .collect()
}

/// Ask each provider what it serves. One that does not answer, or answers
/// in another protocol, offers nothing.
pub async fn scan(sources: &[Source]) -> Catalog {
    let mut catalog = Catalog::default();
    for source in sources {
        match wire::capabilities(&source.socket, CAPABILITIES_WITHIN).await {
            Ok(Capabilities { models, tasks, .. }) => {
                models
                    .iter()
                    .for_each(|cap| catalog.add(&source.socket, cap));
                catalog.served.push(Served {
                    snap: source.snap.clone(),
                    models,
                    tasks,
                });
            }
            Err(e) => myna_core::info_log!("process", "{}: {e}", source.snap),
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
                    installed: cap.install.is_none(),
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
        let to_install = Capability {
            install: Some("model-x".into()),
            ..cap("text.cleanup", "edit", &[("language", &["de"])])
        };
        catalog.add(socket, &to_install);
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
                "text.script zh>zh-Hant",
                "text.cleanup de>de"
            ]
        );
        assert_eq!(catalog.implementations[0].quality, 900);
        assert!(catalog.implementations[0].installed);
        assert_eq!(catalog.models[3].params["to"], "zh-Hant");
        assert!(!catalog.models[0].params.contains_key("to"));
        assert!(!catalog.implementations[4].installed);
    }
}
