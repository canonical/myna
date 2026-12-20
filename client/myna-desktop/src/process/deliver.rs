//! Outputs other than typing, as the daemon runs them: `myna_providers::deliver`
//! with the daemon's packaging.

use myna_graphs::graphs::Graph;

pub use myna_providers::deliver::{Report, copies, copy, speak, speak_at, speaks, types};

/// [`myna_providers::deliver::unreachable`] in this daemon's sandbox.
pub fn unreachable(graph: &Graph) -> Option<String> {
    myna_providers::deliver::unreachable(graph, crate::adapters::current().confined())
}

/// [`myna_providers::deliver::save`] in this daemon's sandbox.
pub fn save(graph: &Graph, text: &str) -> Report {
    myna_providers::deliver::save(graph, text, crate::adapters::current().confined())
}

/// [`myna_providers::deliver::write`] in this daemon's sandbox.
pub fn write(graph: &Graph, raw: &str) -> Report {
    myna_providers::deliver::write(graph, raw, crate::adapters::current().confined())
}
