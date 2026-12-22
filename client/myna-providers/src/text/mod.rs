//! The text models connected providers serve, and a processing graph's
//! steps run on a piece of text through them.

mod catalog;
mod check;
mod plan;
pub mod wire;

use myna_graphs::graphs::Graph;
use myna_settings::history;

pub use catalog::{Catalog, MAX_BUDGET, Model, Source, scan, sources};
pub use plan::{CATALOG_WAIT, LOOK_AGAIN_EVERY, STEP_BUDGET, WARM_WITHIN};
pub use plan::{Planned, for_speaking, preferring, run, step_label, step_name};
pub use plan::{missing, plan, publish, spoken_language, steps, wanted, warm};

use crate::progress::Progress;

/// A piece of text after the graph's steps, and what happened to it.
///
/// A step that cannot run, is too slow or answers nonsense passes its input
/// on: processing never loses text.
#[derive(Debug, Default)]
pub struct Processed {
    pub text: String,
    /// One entry per model that was asked: kinds and counts, never the
    /// providers' wording beyond what the record keeps.
    pub trace: Vec<history::Step>,
    /// A step went without, for want of a model that can run it.
    pub skipped: bool,
    /// Each step that would have run but for a component not installed: the
    /// step's task and the component.
    pub missing: Vec<(String, String)>,
    /// A step's provider did not answer.
    pub silent: bool,
}

/// Run the steps of `graph` that are on, on `text` heard in `language`,
/// through what `catalog` says the providers serve. Models that are cold
/// are given up on after a step's budget: [`warm`] them first when the text
/// is the first.
pub async fn process(
    graph: &Graph,
    language: Option<&str>,
    catalog: &Catalog,
    text: &str,
    progress: Option<&dyn Progress>,
) -> Processed {
    let planned = plan(graph, language, catalog);
    let wanted = wanted(graph, language, catalog);
    let skipped = planned.len() < wanted;
    myna_core::dbg_log!(
        "process",
        "text heard in {}: {} of {wanted} steps run",
        language.filter(|l| !l.is_empty()).unwrap_or("no language"),
        planned.len()
    );
    let missing = if skipped {
        missing(graph, language, catalog)
    } else {
        Vec::new()
    };
    let mut done = Processed {
        text: text.to_owned(),
        skipped,
        missing,
        ..Default::default()
    };
    for step in planned {
        if progress.is_some_and(Progress::cancelled) {
            break;
        }
        let answer = run(
            catalog,
            &step,
            &done.text,
            &mut done.trace,
            progress,
            &mut done.silent,
        )
        .await;
        if let Some(answer) = answer {
            done.text = answer;
        }
    }
    done
}

#[cfg(test)]
mod tests;
