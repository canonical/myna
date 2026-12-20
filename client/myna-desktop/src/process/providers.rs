//! The text models connected providers serve, as implementations the
//! solver routes through.

use std::path::{Path, PathBuf};
use std::time::Duration;

use myna_core::provider_trust::ProviderTrust;
use myna_core::voice_wire::Voice;
use myna_graphs::text::{self, Implementation, Params};
use myna_graphs::text_wire::{Capabilities, Capability, Served};

use myna_orchestrator::backend::share::{self, Provider, ProviderDirs};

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
    /// How long a run of it may take.
    pub budget: Duration,
    /// The component to install before it runs, none once it is installed.
    pub install: Option<String>,
}

/// Every model connected providers serve, installed or not;
/// `implementations[i]` is what `models[i]` does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    pub implementations: Vec<Implementation>,
    pub models: Vec<Model>,
    /// Each provider's reply, as it declared it.
    pub served: Vec<Served>,
    /// The installed voices of the voice providers.
    pub voices: Vec<Voice>,
}

/// A connected text provider.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub provider: String,
    pub socket: PathBuf,
    /// A voice provider, asked for its voices; else a text provider.
    pub voice: bool,
}

/// The text and voice providers connected under `dir` that this packaging
/// takes.
pub fn sources(dir: &ProviderDirs) -> Vec<Source> {
    sources_trusting(dir, crate::adapters::trust(crate::adapters::current()))
}

/// The text and voice providers connected under `dir` that `trust` takes.
pub fn sources_trusting(dir: &ProviderDirs, trust: ProviderTrust) -> Vec<Source> {
    let trusted = |providers: Vec<Provider>, voice| {
        providers.into_iter().filter_map(move |p| {
            let provider = p.id.filter(|id| {
                if voice {
                    trust.trusts_voice(id)
                } else {
                    trust.trusts_text(id)
                }
            })?;
            Some(Source {
                provider,
                socket: p.socket,
                voice,
            })
        })
    };
    trusted(share::text_providers(dir), false)
        .chain(trusted(share::voice_providers(dir), true))
        .collect()
}

/// Ask each provider what it serves. One that does not answer, or answers
/// in another protocol, offers nothing.
pub async fn scan(sources: &[Source]) -> Catalog {
    let mut catalog = Catalog::default();
    for source in sources {
        if source.voice {
            match crate::speech::voices(&source.socket).await {
                Ok(voices) => catalog.voices.extend(voices),
                Err(e) => myna_core::info_log!("process", "{}: {e}", source.provider),
            }
            continue;
        }
        match wire::capabilities(&source.socket, CAPABILITIES_WITHIN).await {
            Ok(Capabilities { models, tasks, .. }) => {
                for cap in &models {
                    catalog.add(&source.socket, cap);
                }
                catalog.served.push(Served {
                    provider: source.provider.clone(),
                    models,
                    tasks,
                });
            }
            Err(e) => myna_core::info_log!("process", "{}: {e}", source.provider),
        }
    }
    catalog
}

/// The longest a step may be given.
pub const MAX_BUDGET: Duration = Duration::from_secs(30 * 60);

/// What a model declares it needs, kept within [`MAX_BUDGET`] and never
/// under the short default.
fn budget(cap: &Capability) -> Duration {
    cap.budget_ms
        .map_or(super::pipeline::STEP_BUDGET, Duration::from_millis)
        .clamp(super::pipeline::STEP_BUDGET, MAX_BUDGET)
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
                budget: budget(cap),
                install: cap.install.clone(),
            });
        }
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    fn budget_of(ms: Option<u64>) -> Duration {
        budget(&Capability {
            budget_ms: ms,
            ..Default::default()
        })
    }

    #[test]
    fn a_step_gets_the_short_default_unless_it_declares_more_and_never_more_than_the_cap() {
        let short = super::super::pipeline::STEP_BUDGET;
        assert_eq!(budget_of(None), short);
        assert_eq!(budget_of(Some(50)), short, "never under the default");
        assert_eq!(budget_of(Some(90_000)), Duration::from_secs(90));
        assert_eq!(budget_of(Some(u64::MAX)), MAX_BUDGET);
    }
}

#[cfg(test)]
mod voice_tests {
    use super::*;

    /// A connected voice snap's voices are part of what the providers serve.
    #[tokio::test]
    async fn the_installed_voices_are_in_the_catalog() {
        let dir = std::env::temp_dir().join(format!("myna-voices-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let share = dir.join("provider");
        std::fs::create_dir_all(&share).expect("share");
        std::fs::write(
            share.join("provider.env"),
            "SNAP_NAME=myna-piper\nUNIX_SOCKET=v.sock\nROLE=voice\n",
        )
        .expect("env");
        let listener = tokio::net::UnixListener::bind(share.join("v.sock")).expect("bind");
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            while let Ok((mut stream, _)) = listener.accept().await {
                let reply = br#"{"protocol":"myna-voice-v1","voices":[{"id":"a","language":"en-US","name":"A"}]}
"#;
                stream.write_all(reply).await.expect("reply");
            }
        });
        let curated = ProviderTrust::curated(&[], &["another-voice"]);
        assert_eq!(sources_trusting(&dir.clone().into(), curated), Vec::new());
        let found = sources_trusting(&dir.clone().into(), ProviderTrust::DIRECTORY);
        assert_eq!(found.len(), 1);
        assert!(found[0].voice);
        let catalog = scan(&found).await;
        assert_eq!(catalog.voices.len(), 1);
        assert_eq!(catalog.voices[0].id, "a");
        assert!(catalog.served.is_empty(), "it serves no text models");
    }
}
