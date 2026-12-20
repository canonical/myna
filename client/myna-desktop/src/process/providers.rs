//! The text and voice providers connected to the daemon: what
//! `myna_providers::text` finds, limited to those this packaging takes.

use myna_orchestrator::backend::share::ProviderDirs;

pub use myna_providers::text::{Catalog, Model, Source, scan};

/// The text and voice providers connected under `dir` that this packaging
/// takes.
pub fn sources(dir: &ProviderDirs) -> Vec<Source> {
    myna_providers::text::sources(dir, crate::adapters::trust(crate::adapters::current()))
}
