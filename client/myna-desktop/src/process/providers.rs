//! The text models connected providers serve, as implementations the
//! solver routes through.

use std::path::{Path, PathBuf};
use std::time::Duration;

use myna_core::text::{self, Implementation, Params, CURATED};
use myna_core::text_wire::{Capabilities, Capability, Served};

use super::wire;

const CAPABILITIES_WITHIN: Duration = Duration::from_secs(2);

/// One way a model runs: the socket, the model id and the parameters that
/// make it do what its implementation says.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub socket: PathBuf,
    pub id: String,
    pub task: String,
    pub params: Params,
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
    pub fn add(&mut self, socket: &Path, cap: &Capability) {
        let Some(declared) = text::implementations(cap) else {
            myna_core::info_log!("process", "{}: class {:?} unknown", cap.id, cap.class);
            return;
        };
        for (implementation, params) in declared {
            self.implementations.push(implementation);
            self.models.push(Model {
                socket: socket.to_owned(),
                id: cap.id.clone(),
                task: cap.task.clone(),
                params,
            });
        }
    }
}
