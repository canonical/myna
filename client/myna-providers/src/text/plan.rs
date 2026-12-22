//! Pure step-planning, catalog lookup, language resolution, and speech
//! translation helpers for [`super::Pipeline`].

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use myna_core::activity::Kind;
use myna_graphs::graphs::Graph;
use myna_graphs::text::{self, Implementation, Outcome, Step, Tongue};
use myna_graphs::text_wire::{Call, StepProgress};
use myna_settings::history;

use super::catalog::Catalog;
use super::{check, wire};
use crate::progress::{Ending as Wait, Progress};

/// How long one step may take, all its models together.
pub const STEP_BUDGET: Duration = Duration::from_millis(1000);
pub const WARM_WITHIN: Duration = Duration::from_secs(30);
/// How long text waits for the providers to say what they serve.
pub const CATALOG_WAIT: Duration = Duration::from_secs(2);

/// The least time between two looks for a component a step lacks.
pub const LOOK_AGAIN_EVERY: Duration = Duration::from_secs(5);

/// Make `found` what the providers serve, telling watchers only of a change.
pub fn publish(catalog: &tokio::sync::watch::Sender<Catalog>, found: Catalog) {
    catalog.send_if_modified(|was| {
        let changed = *was != found;
        *was = found;
        changed
    });
}

/// The steps of `graph` that are on, as the solver reads them.
pub fn steps(graph: &Graph) -> Vec<Step> {
    let on = graph.steps.iter().filter(|step| step.on);
    on.map(|step| Step {
        task: step.task.clone(),
        to: step.params.get("to").map(|to| Tongue::parse(to)),
    })
    .collect()
}

/// One runnable step: the indices of its models in the catalog and the
/// settings the graph holds for it, handed on to each model unchanged.
#[derive(Debug)]
pub struct Planned {
    pub(super) models: Vec<usize>,
    /// What the text is in, which a model that takes any language is told.
    pub(super) language: String,
    pub(super) options: BTreeMap<String, String>,
}

/// The catalog's implementations, where a step that names a `model` among
/// its settings leaves only that model to run its task, as long as it is
/// installed: speed and quality rank the models of a task, and a user's
/// choice outranks both.
pub fn preferring(graph: &Graph, catalog: &Catalog) -> Vec<Implementation> {
    let mut implementations = catalog.implementations.clone();
    for step in graph.steps.iter().filter(|step| step.on) {
        let Some(chosen) = step.params.get("model") else {
            continue;
        };
        let of_task = |i: &usize| {
            catalog
                .models
                .get(*i)
                .is_some_and(|model| model.task == step.task)
        };
        let own: Vec<usize> = (0..implementations.len()).filter(of_task).collect();
        let available = own.iter().any(|&i| {
            catalog.models.get(i).is_some_and(|m| m.id == *chosen)
                && implementations.get(i).is_some_and(|imp| imp.installed)
        });
        if available {
            for i in own
                .into_iter()
                .filter(|&i| catalog.models.get(i).is_some_and(|m| m.id != *chosen))
            {
                if let Some(imp) = implementations.get_mut(i) {
                    imp.installed = false;
                }
            }
        }
    }
    implementations
}

/// The type of text heard in `language`. With none heard or set, the desktop's
/// language is no guess to run a language's steps on: only a step that takes
/// any language reads it.
fn heard_as(language: Option<&str>) -> Tongue {
    match language.filter(|language| !language.is_empty()) {
        Some(language) => myna_settings::language::dictated(Some(language)),
        None => Tongue::unknown(),
    }
}

/// `model`'s parameters, a model that takes any language told the one the
/// text is in.
fn params_for(model: &super::catalog::Model, language: &str) -> BTreeMap<String, String> {
    let mut params = model.params.clone();
    if params.get("language").is_some_and(|said| said == "*") {
        let known = language != Tongue::unknown().language;
        params.insert(
            "language".into(),
            if known { language } else { "" }.to_owned(),
        );
    }
    params
}

/// The runnable steps.
pub fn plan(graph: &Graph, language: Option<&str>, catalog: &Catalog) -> Vec<Planned> {
    let input = heard_as(language);
    let on = graph.steps.iter().filter(|step| step.on);
    let implementations = preferring(graph, catalog);
    let outcomes = text::solve(&steps(graph), &input, &implementations);
    on.zip(outcomes)
        .filter_map(|(step, outcome)| {
            if let Outcome::Runs {
                hops,
                installed: true,
                ..
            } = outcome
            {
                Some(Planned {
                    models: hops.iter().map(|h| h.implementation).collect(),
                    language: input.language.clone(),
                    options: step.params.clone(),
                })
            } else {
                None
            }
        })
        .collect()
}

/// How many of the steps have something to do on text in `language`: those
/// whose text is already what they make have nothing to do and are not
/// failures.
pub fn wanted(graph: &Graph, language: Option<&str>, catalog: &Catalog) -> usize {
    let input = heard_as(language);
    let implementations = preferring(graph, catalog);
    text::solve(&steps(graph), &input, &implementations)
        .iter()
        .filter(|outcome| !matches!(outcome, Outcome::Skipped(text::Skip::Already)))
        .count()
}

/// Load the models `graph`'s steps run on text in `language`, so the first
/// sentence is not given up on while one loads.
pub async fn warm(graph: &Graph, language: Option<&str>, found: &Catalog) {
    for step in plan(graph, language, found) {
        for &i in &step.models {
            let Some(model) = found.models.get(i) else {
                continue;
            };
            let call = Call::Warm {
                model: model.id.clone(),
                task: model.task.clone(),
                params: params_for(model, &step.language),
                options: step.options.clone(),
            };
            if let Err(e) = wire::ask(&model.socket, call, WARM_WITHIN).await {
                myna_core::info_log!("process", "{} not warmed: {e}", model.id);
            }
        }
    }
}

/// The steps that would run on `language` but for a model not installed:
/// each step's task and the component that is to be installed.
pub fn missing(graph: &Graph, language: Option<&str>, catalog: &Catalog) -> Vec<(String, String)> {
    let input = heard_as(language);
    let on = graph.steps.iter().filter(|step| step.on);
    let implementations = preferring(graph, catalog);
    let outcomes = text::solve(&steps(graph), &input, &implementations);
    let mut found = Vec::new();
    for (step, outcome) in on.zip(outcomes) {
        let Outcome::Runs {
            hops,
            installed: false,
            ..
        } = outcome
        else {
            continue;
        };
        for hop in hops {
            let Some(component) = catalog
                .models
                .get(hop.implementation)
                .filter(|_| {
                    implementations
                        .get(hop.implementation)
                        .is_some_and(|imp| !imp.installed)
                })
                .and_then(|m| m.install.clone())
            else {
                continue;
            };
            if !found.iter().any(|(_, c)| *c == component) {
                found.push((step.task.clone(), component));
            }
        }
    }
    found
}

/// What a step is called: its provider's label, else its task.
pub fn step_label(catalog: &Catalog, task: &str) -> String {
    catalog
        .served
        .iter()
        .flat_map(|s| &s.tasks)
        .find(|t| t.task == task)
        .map(|t| t.label.clone())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| task.to_owned())
}

/// The language the text is in after the steps: the setup's, else the
/// dictation's, carried through any translation.
pub fn spoken_language(graph: &Graph, dictated: Option<&str>, impls: &[Implementation]) -> String {
    let said = Some(graph.language.as_str())
        .filter(|l| !l.is_empty())
        .or(dictated);
    let input = myna_settings::language::dictated(said);
    text::output(&steps(graph), &input, impls).language
}

/// What a Speak output reads, and the language it is in: the typed text
/// after that output's own steps, which type never sees.
pub async fn for_speaking(
    graph: &Graph,
    dictated: Option<&str>,
    catalog: &Catalog,
    typed: &str,
) -> (String, String) {
    let language = spoken_language(graph, dictated, &catalog.implementations);
    let Some(own) = graph
        .outputs
        .iter()
        .find(|o| o.sink == myna_graphs::graphs::Sink::Speak)
        .filter(|o| o.steps.iter().any(|s| s.on))
    else {
        return (typed.to_owned(), language);
    };
    let sub = Graph {
        steps: own.steps.clone(),
        language: String::new(),
        ..graph.clone()
    };
    let mut text = typed.to_owned();
    let mut trace = Vec::new();
    for step in plan(&sub, Some(&language), catalog) {
        let answered = run(catalog, &step, &text, &mut trace, None, &mut false).await;
        if let Some(answer) = answered {
            text = answer;
        }
    }
    let after = spoken_language(&sub, Some(&language), &catalog.implementations);
    (text, after)
}

/// What the step is called to the user: the provider's label for its task.
pub fn step_name(catalog: &Catalog, task: &str) -> String {
    catalog
        .served
        .iter()
        .flat_map(|served| &served.tasks)
        .find(|t| t.task == task && !t.label.is_empty())
        .map_or_else(
            || task.rsplit('.').next().unwrap_or(task).to_owned(),
            |t| t.label.clone(),
        )
}

/// One step through its models, all or nothing, each answer checked by its
/// class against the text it was given.
pub async fn run(
    catalog: &Catalog,
    step: &Planned,
    text: &str,
    trace: &mut Vec<history::Step>,
    activity: Option<&dyn Progress>,
    silent: &mut bool,
) -> Option<String> {
    let models = &step.models;
    let budget = models
        .iter()
        .filter_map(|&i| catalog.models.get(i).map(|m| m.budget))
        .max();
    let deadline = Instant::now() + budget.unwrap_or(STEP_BUDGET);
    let mut text = text.to_owned();
    for &i in models {
        let Some((imp, model)) = catalog.implementations.get(i).zip(catalog.models.get(i)) else {
            continue;
        };
        let left = deadline.saturating_duration_since(Instant::now());
        let call = Call::Run {
            model: model.id.clone(),
            task: model.task.clone(),
            params: params_for(model, &step.language),
            options: step.options.clone(),
            text: text.clone(),
            deadline_ms: u64::try_from(left.as_millis()).unwrap_or(u64::MAX),
            progress: true,
        };
        // Counts and kinds only: never a word of the text or the answer.
        let started = Instant::now();
        let mut step = history::Step {
            task: model.task.clone(),
            model: model.id.clone(),
            input: text.clone(),
            ..Default::default()
        };
        let asked = match activity {
            Some(activity) if activity.was_skipped(&step_name(catalog, &model.task)) => None,
            Some(activity) => {
                activity.begin(Kind::Step, &step_name(catalog, &model.task));
                let skip = activity.skipped();
                let mut report = |said: StepProgress| activity.report(&said);
                let asked = tokio::select! {
                    asked = wire::ask_reporting(&model.socket, call, left, &mut report) => Some(asked),
                    () = skip => None,
                };
                let ending = match &asked {
                    Some(Ok(_)) => Wait::Done,
                    Some(Err(_)) => Wait::Failed,
                    None => Wait::Skipped,
                };
                activity.end(ending);
                asked
            }
            None => Some(wire::ask(&model.socket, call, left).await),
        };
        let skipped = match asked {
            Some(Ok(Some(answer))) => match check::verdict(imp.class, &text, &answer.text) {
                Ok(()) => {
                    text = answer.text;
                    step.output.clone_from(&text);
                    step.fired = answer.fired;
                    step.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    trace.push(step);
                    continue;
                }
                Err(why) => {
                    step.output = answer.text;
                    format!("{why:?}")
                }
            },
            Some(Ok(None)) => "no text".into(),
            Some(Err(wire::WireError::Refused(_))) => "refused".into(),
            Some(Err(e)) => {
                *silent = true;
                e.to_string()
            }
            None => "skipped by the user".into(),
        };
        step.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        step.skipped = Some(skipped.clone());
        myna_core::info_log!(
            "process",
            "{} skipped: {skipped} ({} chars, answer {})",
            model.task,
            text.chars().count(),
            step.output.chars().count()
        );
        trace.push(step);
        return None;
    }
    Some(text)
}
