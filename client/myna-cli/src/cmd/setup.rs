//! What `transcribe` and `process` share: the setup a run uses and the text
//! models connected providers serve.

use myna_core::provider_trust::ProviderTrust;
use myna_graphs::graphs::{Graph, Graphs};
use myna_orchestrator::backend::share::ProviderDirs;
use myna_providers::text::{self, Catalog, Processed};
use myna_settings::settings::Settings;
use serde_json::{Value, json};

use crate::cli::Failure;

/// The setup a run uses: the one `--setup` names, else the dictation setup in
/// use, else none (the text as it comes).
pub(crate) struct Setup {
    pub(crate) graph: Graph,
    pub(crate) settings: Settings,
}

impl Setup {
    pub(crate) fn load(id: Option<&str>) -> Result<Self, Failure> {
        let mut settings = Settings::load();
        if settings.processing.graphs.is_empty() {
            settings.processing = Graphs::shipped();
        }
        let graph = match id {
            Some(id) => settings.processing.graph(id).cloned().ok_or_else(|| {
                Failure::failed("unknown_setup", format!("no setup with the id {id}"))
            })?,
            None => settings
                .processing
                .active()
                .cloned()
                .unwrap_or_else(|| Graph::new("none", "As spoken", Vec::new())),
        };
        Ok(Self { graph, settings })
    }

    /// The speech model provider the setup runs on, if it names one.
    pub(crate) fn speech_provider(&self) -> Option<String> {
        myna_graphs::graphs::model_provider(
            self.graph.model.provider.clone(),
            self.settings.speech_model.clone(),
        )
    }

    /// The language the setup assumes, else the one set for dictation.
    pub(crate) fn language(&self) -> Option<String> {
        Some(self.graph.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| self.settings.language.clone())
    }

    /// The setup's id for `--json`: none when the text went through as it
    /// comes because nothing was chosen.
    pub(crate) fn id(&self, asked: Option<&str>) -> Option<String> {
        asked
            .map(str::to_owned)
            .or_else(|| (self.graph.id != "none").then(|| self.graph.id.clone()))
    }
}

/// The text models the providers under `dirs` serve.
pub(crate) async fn catalog(dirs: &ProviderDirs) -> Catalog {
    text::scan(&text::sources(dirs, ProviderTrust::DIRECTORY)).await
}

/// The `--json` fields of a graph run, never the text it went through.
pub(crate) fn processing(done: &Processed) -> Value {
    json!({
        "steps": done.trace.iter().map(|s| json!({
            "task": s.task,
            "model": s.model,
            "ms": s.ms,
            "skipped": s.skipped,
        })).collect::<Vec<_>>(),
        "skipped": done.skipped,
        "silent": done.silent,
        "missing": done.missing.iter().map(|(task, component)| json!({
            "task": task,
            "component": component,
        })).collect::<Vec<_>>(),
    })
}
