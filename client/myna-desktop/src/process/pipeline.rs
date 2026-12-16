//! The active graph, run on each piece of text bound for the field.
//!
//! What the connected providers serve is asked again at every press, in the
//! background, and each piece is routed afresh through what was found, so
//! installing a model changes the next dictation without a restart.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use gettextrs::gettext;
use myna_core::activity::Kind;
use myna_graphs::graphs::Graph;
use myna_graphs::text::{self, Implementation, Outcome, Step, Tongue};
use myna_graphs::text_wire::{Call, StepProgress};
use myna_platform::clipboard::Clipboard;
use myna_platform::speech::Speaker;
use myna_settings::history::{self, Entry, Outcome as Ending};

use super::check;
use super::deliver;
use super::providers::{self, Catalog, Source};
use super::wire;
use crate::activity::{Cancel, Ending as Wait, Tracker};
use crate::live::Live;

/// How long one step may take, all its models together.
pub const STEP_BUDGET: Duration = Duration::from_millis(1000);
const WARM_WITHIN: Duration = Duration::from_secs(30);
/// How long text waits for the providers to say what they serve.
const CATALOG_WAIT: Duration = Duration::from_secs(2);

/// Turns heard text into the text to type.
#[async_trait]
pub trait Processor: Send {
    /// A dictation is starting.
    fn prepare(&mut self) {}

    /// Whether text must be held back from the field until processed, as of
    /// the last `prepare`.
    fn holds(&self) -> bool {
        false
    }

    /// Never fails: a step that cannot run, is too slow or answers nonsense
    /// passes its input on, so a dictation is never lost to processing.
    async fn process(&mut self, text: String) -> String;

    /// Why the outputs of the dictation that just started cannot take its
    /// text, before any of it is heard; none when they can.
    fn unreachable(&self) -> Option<String> {
        None
    }

    /// The speech model reports `language` for the text that follows.
    fn heard_language(&mut self, _language: &str) {}

    /// `process` for text that may still change and is shown, not kept: it
    /// leaves no record.
    async fn process_draft(&mut self, text: String) -> String {
        self.process(text).await
    }

    /// Whether a draft went through as heard since last asked, because a
    /// model it needs is still loading.
    fn took_unloaded(&mut self) -> bool {
        false
    }

    /// Returns once the models loading for the language just heard are.
    async fn loaded(&mut self) {}

    /// Whether text goes into the field; not when the dictation only saves.
    fn types(&self) -> bool {
        true
    }

    /// Set when the user gives the dictation up with Escape.
    fn cancel(&self) -> Option<std::sync::Arc<Cancel>> {
        None
    }

    /// Why a step could not run on the last text, said once to the person
    /// when the text went through as heard; none when every step ran.
    fn problem(&self) -> Option<String> {
        None
    }

    /// What to tell the user about a failed delivery of the dictation that
    /// just `finished`, once.
    fn notice(&mut self) -> Option<String> {
        None
    }

    /// `text` was typed as heard, without being held for processing.
    fn passed(&mut self, _text: &str) {}

    /// The dictation ended so: `unprocessed` is held text it never typed.
    async fn finished(&mut self, _ending: Ending, _unprocessed: &str) {}
}

/// The clipboard of a daemon that has no desktop component to ask.
struct NoClipboard;

#[async_trait]
impl Clipboard for NoClipboard {
    async fn set_text(&self, _text: &str) -> Result<(), myna_platform::clipboard::ClipboardError> {
        Err(myna_platform::clipboard::ClipboardError::Unavailable(
            "no desktop component".into(),
        ))
    }
}

/// Types what was heard.
#[derive(Debug)]
pub struct Unprocessed;

#[async_trait]
impl Processor for Unprocessed {
    async fn process(&mut self, text: String) -> String {
        text
    }
}

pub struct Pipeline {
    graph: tokio::sync::watch::Receiver<Option<Graph>>,
    /// The graph a press runs, when it is not just the one in use.
    per_press: Option<std::sync::Arc<dyn Fn() -> Option<Graph> + Send + Sync>>,
    language: Live<Option<String>>,
    sources: std::sync::Arc<dyn Fn() -> Vec<Source> + Send + Sync>,
    catalog: std::sync::Arc<tokio::sync::watch::Sender<Catalog>>,
    /// The graph and language as the dictation started: a switch applies
    /// from the next dictation.
    started: (Option<Graph>, Option<String>),
    /// The language the speech model last reported for this dictation; it
    /// outranks the spoken-language setting `started` carries.
    heard: Option<String>,
    /// Whether dictations are recorded, and this one so far.
    /// Seconds a dictation is kept in the record; none while not recording.
    history: Live<Option<u64>>,
    record: Entry,
    record_to: Option<PathBuf>,
    speaker: std::sync::Arc<dyn Speaker>,
    clipboard: Option<std::sync::Arc<dyn Clipboard>>,
    notice: Option<String>,
    /// File transcriptions, and the text file of the one this press runs.
    files: Option<std::sync::Arc<crate::files::FileJobs>>,
    file: Option<String>,
    /// What the steps and outputs report about a long wait.
    activity: Option<std::sync::Arc<Tracker>>,
    /// A step the last text went through without, for want of a model.
    skipped: bool,
    /// What the last text's steps needed installed and was not: the step's
    /// task and the component, for the notice.
    missing: Vec<(String, String)>,
    /// A step's provider did not answer the last text.
    silent: bool,
    /// When the providers were last asked again for a missing component.
    looked: Option<tokio::time::Instant>,
    /// The models a session, a language just heard, an installed component
    /// or a step that did not answer asked to load.
    warming: Option<tokio::task::JoinHandle<()>>,
    /// When a step that did not answer last had its models warmed.
    rewarmed: Option<tokio::time::Instant>,
    /// A draft went through as heard while they were.
    unloaded: bool,
    /// What the microphone heard this press, kept with its record.
    tape: Option<crate::tape::Tape>,
    /// The speech model's snap and engine that served this press.
    served: Option<Live<Option<(String, String)>>>,
}

impl std::fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline").finish_non_exhaustive()
    }
}

impl Pipeline {
    /// `sources` lists the connected text providers when asked.
    pub fn new(
        graph: tokio::sync::watch::Receiver<Option<Graph>>,
        language: Live<Option<String>>,
        history: Live<Option<u64>>,
        sources: impl Fn() -> Vec<Source> + Send + Sync + 'static,
    ) -> Self {
        let mut pipeline = Self {
            graph,
            per_press: None,
            language,
            sources: std::sync::Arc::new(sources),
            catalog: std::sync::Arc::new(tokio::sync::watch::Sender::new(Catalog::default())),
            started: (None, None),
            heard: None,
            history,
            record: Entry::default(),
            record_to: history::path(),
            speaker: std::sync::Arc::new(crate::speech::VoiceSpeech::new(None)),
            clipboard: None,
            notice: None,
            files: None,
            file: None,
            activity: None,
            skipped: false,
            missing: Vec::new(),
            silent: false,
            looked: None,
            warming: None,
            rewarmed: None,
            unloaded: false,
            tape: None,
            served: None,
        };
        pipeline.prepare();
        pipeline
    }

    /// Read dictations aloud through `speaker`.
    #[must_use]
    pub fn speaker(mut self, speaker: std::sync::Arc<dyn Speaker>) -> Self {
        self.speaker = speaker;
        self
    }

    /// Put dictations on the clipboard through `clipboard`; without one a
    /// Clipboard output reports that it cannot.
    #[must_use]
    pub fn clipboard(mut self, clipboard: std::sync::Arc<dyn Clipboard>) -> Self {
        self.clipboard = Some(clipboard);
        self
    }

    /// Keep what `tape` recorded with each dictation's record.
    #[must_use]
    pub fn tape(mut self, tape: crate::tape::Tape) -> Self {
        self.tape = Some(tape);
        self
    }

    /// Record which speech model `served` says heard each dictation.
    #[must_use]
    pub fn served(mut self, served: Live<Option<(String, String)>>) -> Self {
        self.served = Some(served);
        self
    }

    /// Run the file jobs `files` queues as presses.
    #[must_use]
    pub fn files(mut self, files: std::sync::Arc<crate::files::FileJobs>) -> Self {
        self.files = Some(files);
        self
    }

    /// Report each step and output to `activity` while it runs.
    #[must_use]
    pub fn activity(mut self, activity: std::sync::Arc<Tracker>) -> Self {
        self.activity = Some(activity);
        self
    }

    /// Read the graph at each press from `graph`, not the one in use.
    #[must_use]
    pub fn per_press(mut self, graph: impl Fn() -> Option<Graph> + Send + Sync + 'static) -> Self {
        self.per_press = Some(std::sync::Arc::new(graph));
        self
    }

    /// Ask the providers afresh each time `requests` is notified, as a press
    /// does but without warming anything.
    pub fn rescan_on(&self, requests: std::sync::Arc<tokio::sync::Notify>) {
        let (sources, catalog) = (
            std::sync::Arc::clone(&self.sources),
            std::sync::Arc::clone(&self.catalog),
        );
        tokio::spawn(async move {
            loop {
                requests.notified().await;
                publish(&catalog, providers::scan(&sources()).await);
            }
        });
    }

    /// What the providers served when last asked, and each change.
    pub fn catalog(&self) -> tokio::sync::watch::Receiver<Catalog> {
        self.catalog.subscribe()
    }
}

/// The least time between two looks for a component a step lacks.
const LOOK_AGAIN_EVERY: Duration = Duration::from_secs(5);

/// Make `found` what the providers serve, telling watchers only of a change.
fn publish(catalog: &tokio::sync::watch::Sender<Catalog>, found: Catalog) {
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
struct Planned {
    models: Vec<usize>,
    options: BTreeMap<String, String>,
}

/// The catalog's implementations, where a step that names a `model` among
/// its settings leaves only that model to run its task, as long as it is
/// installed: speed and quality rank the models of a task, and a user's
/// choice outranks both.
fn preferring(graph: &Graph, catalog: &Catalog) -> Vec<Implementation> {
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

/// The runnable steps.
fn plan(graph: &Graph, language: Option<&str>, catalog: &Catalog) -> Vec<Planned> {
    let input = myna_settings::language::dictated(language);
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
fn wanted(graph: &Graph, language: Option<&str>, catalog: &Catalog) -> usize {
    let input = myna_settings::language::dictated(language);
    let implementations = preferring(graph, catalog);
    text::solve(&steps(graph), &input, &implementations)
        .iter()
        .filter(|outcome| !matches!(outcome, Outcome::Skipped(text::Skip::Already)))
        .count()
}

/// Load the models `graph`'s steps run on text in `language`, so the first
/// sentence is not given up on while one loads.
async fn warm(graph: &Graph, language: Option<&str>, found: &Catalog) {
    for step in plan(graph, language, found) {
        for &i in &step.models {
            let Some(model) = found.models.get(i) else {
                continue;
            };
            let call = Call::Warm {
                model: model.id.clone(),
                task: model.task.clone(),
                params: model.params.clone(),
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
fn missing(graph: &Graph, language: Option<&str>, catalog: &Catalog) -> Vec<(String, String)> {
    let input = myna_settings::language::dictated(language);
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
fn step_label(catalog: &Catalog, task: &str) -> String {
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
fn spoken_language(graph: &Graph, dictated: Option<&str>, impls: &[Implementation]) -> String {
    let said = Some(graph.language.as_str())
        .filter(|l| !l.is_empty())
        .or(dictated);
    let input = myna_settings::language::dictated(said);
    text::output(&steps(graph), &input, impls).language
}

/// What a Speak output reads, and the language it is in: the typed text
/// after that output's own steps, which type never sees.
async fn for_speaking(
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

impl Pipeline {
    /// The steps run on `text`; `record` keeps it in the dictation's record.
    async fn through(&mut self, text: String, record: bool) -> String {
        let (Some(graph), setting) = &self.started.clone() else {
            return text;
        };
        let language = &self.heard.clone().or_else(|| setting.clone());
        // The providers are asked when a dictation starts; text that comes
        // before they have answered waits a moment rather than skip its steps.
        if self.catalog.borrow().models.is_empty() && !(self.sources)().is_empty() {
            let mut found = self.catalog.subscribe();
            drop(tokio::time::timeout(CATALOG_WAIT, found.changed()).await);
        }
        self.warm_what_changed(graph, language.as_deref());
        // Text that is kept waits for the models of the language just heard,
        // which a step would otherwise give up on while they load.
        if let Some(warming) = self.warming.take_if(|_| record) {
            drop(tokio::time::timeout(WARM_WITHIN, warming).await);
        }
        // A draft does not wait for a model that is still loading and is not
        // failing for it: it shows as heard until the load is done.
        if !record && self.warming.as_ref().is_some_and(|w| !w.is_finished()) {
            self.unloaded = true;
            (self.skipped, self.silent) = (false, false);
            self.missing.clear();
            return text;
        }
        let catalog = self.catalog.borrow().clone();
        if record {
            crate::hold::append(&mut self.record.heard, &text);
            self.record.language =
                myna_settings::language::dictated(language.as_deref()).to_string();
        }
        let mut text = text;
        let planned = plan(graph, language.as_deref(), &catalog);
        self.skipped = planned.len() < wanted(graph, language.as_deref(), &catalog);
        self.missing = if self.skipped {
            missing(graph, language.as_deref(), &catalog)
        } else {
            Vec::new()
        };
        if !self.missing.is_empty() {
            self.look_again();
        }
        let mut trace = Vec::new();
        self.silent = false;
        for step in planned {
            if self.cancel().is_some_and(|c| c.is_set()) {
                break;
            }
            if let Some(answer) = run(
                &catalog,
                &step,
                &text,
                &mut trace,
                self.activity.as_deref(),
                &mut self.silent,
            )
            .await
            {
                text = answer;
            }
        }
        if record {
            self.record.add_piece(trace);
            crate::hold::append(&mut self.record.typed, &text);
        }
        text
    }

    /// Load the models of a step that was missing its component and has it
    /// now, or that did not answer the last text: a model the session did
    /// not start with is cold, and a step gives up on it before it loads.
    fn warm_what_changed(&mut self, graph: &Graph, language: Option<&str>) {
        let catalog = self.catalog.borrow().clone();
        let installed = !self.missing.is_empty() && missing(graph, language, &catalog).is_empty();
        let now = tokio::time::Instant::now();
        let loading = self.warming.as_ref().is_some_and(|w| !w.is_finished());
        let silent = self.silent
            && !loading
            && self
                .rewarmed
                .is_none_or(|then| now.duration_since(then) >= LOOK_AGAIN_EVERY);
        if !installed && !silent {
            return;
        }
        self.rewarmed = Some(now);
        let (graph, language) = (graph.clone(), language.map(str::to_owned));
        self.warming = Some(tokio::spawn(async move {
            warm(&graph, language.as_deref(), &catalog).await;
        }));
    }

    /// Ask the providers again, in the background and now and then, whether
    /// the component a step lacks has been installed: a captions session
    /// runs for minutes, and nothing else asks while it does.
    fn look_again(&mut self) {
        let now = tokio::time::Instant::now();
        if self
            .looked
            .is_some_and(|then| now.duration_since(then) < LOOK_AGAIN_EVERY)
        {
            return;
        }
        self.looked = Some(now);
        let (sources, catalog) = ((self.sources)(), std::sync::Arc::clone(&self.catalog));
        tokio::spawn(async move {
            publish(&catalog, providers::scan(&sources).await);
        });
    }

    fn delivering(&self, to_do: bool, name: String) {
        if let (Some(activity), true) = (&self.activity, to_do) {
            activity.begin(Kind::Delivering, &name);
        }
    }

    fn delivered(&self, report: &deliver::Report) {
        if let Some(activity) = &self.activity {
            let failed = report.delivered.iter().any(|d| !d.ok);
            activity.end(if failed { Wait::Failed } else { Wait::Done });
        }
    }
}

#[async_trait]
impl Processor for Pipeline {
    fn prepare(&mut self) {
        self.file = self
            .files
            .as_ref()
            .filter(|files| files.begin())
            .and_then(|files| files.running());
        // The microphone is about to open: it must not hear Myna reading. A
        // file job uses no microphone.
        if self.file.is_none() {
            self.speaker.hush();
        }
        let graph = match &self.per_press {
            Some(graph) => graph(),
            None => self.graph.borrow().clone(),
        };
        let graph = match (&self.file, graph) {
            (Some(name), Some(graph)) => Some(crate::files::for_file(graph, name)),
            (_, graph) => graph,
        };
        self.started = (graph, self.language.get());
        self.heard = None;
        self.record = Entry::default();
        if let Some(activity) = &self.activity {
            activity.begin_dictation();
            activity.file(self.file.is_some());
        }
        let (sources, catalog) = ((self.sources)(), std::sync::Arc::clone(&self.catalog));
        let (graph, language) = self.started.clone();
        self.warming = Some(tokio::spawn(async move {
            let found = providers::scan(&sources).await;
            publish(&catalog, found.clone());
            let Some(graph) = graph else { return };
            warm(&graph, language.as_deref(), &found).await;
        }));
    }

    fn holds(&self) -> bool {
        self.started
            .0
            .as_ref()
            .is_some_and(|graph| graph.steps.iter().any(|s| s.on))
    }

    fn heard_language(&mut self, language: &str) {
        if self.heard.as_deref() == Some(language) {
            return;
        }
        self.heard = Some(language.to_owned());
        // The route for what is heard was not known when the dictation
        // began, so its models were not loaded.
        let Some(graph) = self.started.0.clone() else {
            return;
        };
        let (language, catalog) = (language.to_owned(), self.catalog.borrow().clone());
        self.warming = Some(tokio::spawn(async move {
            warm(&graph, Some(&language), &catalog).await;
        }));
    }

    async fn process(&mut self, text: String) -> String {
        self.through(text, true).await
    }

    async fn process_draft(&mut self, text: String) -> String {
        self.through(text, false).await
    }

    fn took_unloaded(&mut self) -> bool {
        std::mem::take(&mut self.unloaded)
    }

    async fn loaded(&mut self) {
        // Awaited by reference, so a caller that gives up leaves it to the
        // next; a finished handle must not be polled again.
        if let Some(warming) = self.warming.as_mut() {
            drop(warming.await);
            self.warming = None;
        }
    }

    fn types(&self) -> bool {
        self.started.0.as_ref().is_none_or(deliver::types)
    }

    fn problem(&self) -> Option<String> {
        if let Some((task, component)) = self.missing.first() {
            // TRANSLATORS: {step} is a step such as "Translate", {component}
            // the add-on to install, such as "translate-zh-hans-en".
            let frame =
                gettext("{step} needs {component} installed, so the words show as they were heard");
            Some(
                frame
                    .replace("{step}", &step_label(&self.catalog.borrow(), task))
                    .replace("{component}", component),
            )
        } else if self.skipped {
            Some(gettext(
                "A step cannot run here, so the words show as they were heard",
            ))
        } else if self.silent {
            Some(gettext(
                "A step is not answering, so the words show as they were heard",
            ))
        } else {
            None
        }
    }

    fn cancel(&self) -> Option<std::sync::Arc<Cancel>> {
        self.activity.as_ref().map(|a| a.cancel())
    }

    fn notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    fn passed(&mut self, text: &str) {
        crate::hold::append(&mut self.record.heard, text);
        crate::hold::append(&mut self.record.typed, text);
    }

    fn unreachable(&self) -> Option<String> {
        self.started.0.as_ref().and_then(deliver::unreachable)
    }

    /// One entry for the whole dictation, however many pieces it was typed
    /// in, with or without a graph.
    #[expect(
        clippy::too_many_lines,
        reason = "pre-existing long function; tracked for burn-down in split-desktop-monoliths"
    )]
    async fn finished(&mut self, ending: Ending, unprocessed: &str) {
        let ending = if self.cancel().is_some_and(|c| c.is_set()) {
            Ending::Cancelled
        } else {
            ending
        };
        let mut entry = std::mem::take(&mut self.record);
        // Taken whatever happens next, so a press never keeps another's.
        let audio = self.tape.as_ref().and_then(crate::tape::Tape::take);
        if !unprocessed.trim().is_empty() {
            crate::hold::append(&mut entry.heard, unprocessed.trim());
        }
        // Outputs come before the record: a dictation is saved even when
        // it is not kept in the history. The session is over, so the
        // microphone is closed before anything is spoken.
        if ending != Ending::Cancelled {
            if let Some(graph) = &self.started.0 {
                let mut report = deliver::save(graph, &entry.typed);
                self.delivering(deliver::copies(graph, &entry.typed), gettext("Clipboard"));
                let copied = match &self.clipboard {
                    Some(clipboard) => deliver::copy(clipboard.as_ref(), graph, &entry.typed).await,
                    None => deliver::copy(&NoClipboard, graph, &entry.typed).await,
                };
                self.delivered(&copied);
                report.delivered.extend(copied.delivered);
                report.notice = report.notice.or(copied.notice);
                let catalog = self.catalog.borrow().clone();
                let (heard, spoken_in) =
                    for_speaking(graph, self.started.1.as_deref(), &catalog, &entry.typed).await;
                self.delivering(deliver::speaks(graph, &heard), gettext("Read aloud"));
                let spoken =
                    deliver::speak(self.speaker.as_ref(), graph, Some(&spoken_in), &heard).await;
                self.delivered(&spoken);
                report.delivered.extend(spoken.delivered);
                report.notice = report.notice.or(spoken.notice);
                if let Some(name) = &self.file {
                    // A transcript is never lost: when no output took it,
                    // it goes to the text file named after the recording —
                    // unless that exact file was already tried and failed.
                    let lost = !report.delivered.iter().any(|d| d.ok);
                    let already_tried = report
                        .delivered
                        .iter()
                        .any(|d| d.output == format!("file:{name}"));
                    if lost && !already_tried && !entry.typed.trim().is_empty() {
                        let mut own = graph.clone();
                        own.outputs = vec![crate::files::own(name)];
                        let saved = deliver::save(&own, &entry.typed);
                        report.delivered.extend(saved.delivered);
                        report.notice = match (report.notice, saved.notice) {
                            (Some(first), Some(then)) if first == then => Some(first),
                            (Some(first), Some(then)) => Some(format!("{first}. {then}")),
                            (first, then) => first.or(then),
                        };
                    }
                }
                self.notice = report.notice;
                entry.delivered = report.delivered;
            }
        }
        if let (Some(files), Some(_)) = (&self.files, self.file.take()) {
            let done = |output: &str| {
                entry
                    .delivered
                    .iter()
                    .filter(|d| d.ok)
                    .filter_map(|d| d.output.strip_prefix(output))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            let mut saved = done("file:");
            saved.dedup();
            let copied = entry
                .delivered
                .iter()
                .any(|d| d.ok && d.output == "clipboard");
            let message = if ending == Ending::Cancelled {
                gettext("Cancelled")
            } else if entry.typed.trim().is_empty() {
                gettext("No speech found")
            } else {
                self.notice.clone().unwrap_or_default()
            };
            let reached = (copied || !saved.is_empty()) && ending != Ending::Cancelled;
            files.finish(crate::files::FileResult {
                ok: reached,
                message,
                saved,
                copied,
                ..Default::default()
            });
        }
        let Some(path) = &self.record_to else {
            return;
        };
        let Some(keep) = self.history.get() else {
            return;
        };
        if entry.heard.trim().is_empty() {
            return;
        }
        entry.time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        if let Some(graph) = &self.started.0 {
            entry.graph = (graph.id.clone(), graph.name.clone());
        }
        entry.outcome = ending;
        if let Some((model, engine)) = self.served.as_ref().and_then(Live::get) {
            (entry.model, entry.engine) = (model, engine);
        }
        if let Some((format, pcm)) = audio {
            match history::save_audio(path, entry.time, &format, &pcm) {
                Ok(name) => entry.audio = name,
                Err(e) => myna_core::info_log!("process", "recording not kept: {e}"),
            }
        }
        if let Err(e) = history::append(path, &entry, keep) {
            myna_core::info_log!("process", "dictation not recorded: {e}");
            if let Some(audio) = history::audio_path(path, &entry) {
                drop(std::fs::remove_file(audio));
            }
        }
    }
}

/// What the step is called to the user: the provider's label for its task.
fn step_name(catalog: &Catalog, task: &str) -> String {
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
async fn run(
    catalog: &Catalog,
    step: &Planned,
    text: &str,
    trace: &mut Vec<history::Step>,
    activity: Option<&Tracker>,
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
            params: model.params.clone(),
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
            Some(Ok(Some(answer))) => match check::verdict(imp.class, &text, &answer) {
                Ok(()) => {
                    text = answer;
                    step.output.clone_from(&text);
                    step.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    trace.push(step);
                    continue;
                }
                Err(why) => {
                    step.output = answer;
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

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::graphs::GraphStep;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    /// A provider of one English cleanup model that answers every run with
    /// `answer`.
    fn provider(name: &str, answer: &'static str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-pipeline-{}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let reply = if line.contains("capabilities") {
                    r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]}}]}"#.to_owned()
                } else {
                    serde_json::json!({ "text": answer }).to_string()
                };
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        path
    }

    fn two_cleanup_models() -> Catalog {
        let mut catalog = Catalog::default();
        for id in ["a", "b"] {
            let cap = myna_graphs::text_wire::Capability {
                id: id.into(),
                task: "text.cleanup".into(),
                class: "edit".into(),
                covers: BTreeMap::from([("language".to_owned(), vec!["en".to_owned()])]),
                ..Default::default()
            };
            catalog.add(std::path::Path::new("/none"), &cap);
        }
        catalog
    }

    #[test]
    fn a_step_that_names_an_installed_model_leaves_only_it_to_run_and_a_gone_one_changes_nothing() {
        let catalog = two_cleanup_models();
        let graph = |model: Option<&str>| {
            let step = GraphStep::new("text.cleanup");
            let step = model.map_or(step.clone(), |m| step.with("model", m));
            Graph::new("g", "G", vec![step])
        };
        let installed = |g: &Graph| -> Vec<bool> {
            preferring(g, &catalog)
                .iter()
                .map(|i| i.installed)
                .collect()
        };
        assert_eq!(installed(&graph(None)), [true, true]);
        assert_eq!(installed(&graph(Some("b"))), [false, true]);
        assert_eq!(installed(&graph(Some("a"))), [true, false]);
        assert_eq!(installed(&graph(Some("gone"))), [true, true]);
        let mut off = graph(Some("b"));
        off.steps[0].on = false;
        assert_eq!(installed(&off), [true, true]);
    }

    /// A provider of one English cleanup model that answers "hi" to a run
    /// carrying the setting `tau` as 0.8 and hands the text back otherwise.
    fn provider_of_settings(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-options-{}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let reply = if line.contains("capabilities") {
                    r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]}}]}"#.to_owned()
                } else if line.contains(r#""options":{"tau":"0.8"}"#) {
                    r#"{"text":"hi"}"#.to_owned()
                } else {
                    r#"{"text":"um hi"}"#.to_owned()
                };
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        path
    }

    #[tokio::test]
    async fn a_steps_settings_go_to_its_models_and_a_switched_off_step_keeps_its_own() {
        let socket = provider_of_settings("tau");
        let off = GraphStep {
            on: false,
            ..GraphStep::new("text.cleanup").with("tau", "0.1")
        };
        let steps = vec![off, GraphStep::new("text.cleanup").with("tau", "0.8")];
        let mut set = pipeline(Some(socket.clone()), steps).await;
        assert_eq!(set.process("um hi".into()).await, "hi");
        let mut unset = pipeline(Some(socket), vec![GraphStep::new("text.cleanup")]).await;
        assert_eq!(unset.process("um hi".into()).await, "um hi");
    }

    /// A provider of the same model, whose runs say each `(wait in ms,
    /// line)` of `script` in turn, and declare `budget_ms`.
    fn slow_provider(name: &str, budget_ms: u64, script: Vec<(u64, String)>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-slow-{}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let script = script.clone();
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut line = String::new();
                    BufReader::new(read).read_line(&mut line).await.unwrap();
                    if line.contains("capabilities") {
                        let caps = format!(
                            r#"{{"protocol":"myna-text-v1","models":[{{"id":"t","task":"text.cleanup","class":"edit","budget_ms":{budget_ms},"covers":{{"language":["en"]}}}}],"tasks":[{{"task":"text.cleanup","label":"Ask AI","description":"d"}}]}}"#
                        );
                        drop(write.write_all(format!("{caps}\n").as_bytes()).await);
                        return;
                    }
                    if line.contains(r#""op":"warm""#) {
                        drop(write.write_all(b"{}\n").await);
                        return;
                    }
                    for (wait, reply) in script {
                        tokio::time::sleep(Duration::from_millis(wait)).await;
                        if write
                            .write_all(format!("{reply}\n").as_bytes())
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                });
            }
        });
        path
    }

    fn tracked() -> (
        std::sync::Arc<Tracker>,
        tokio::sync::mpsc::UnboundedReceiver<crate::activity::Out>,
    ) {
        let (tracker, rx) = Tracker::new(myna_core::activity::Timing::default());
        (std::sync::Arc::new(tracker), rx)
    }

    #[tokio::test]
    async fn a_step_that_declares_a_longer_budget_gets_it_and_is_published_as_it_runs() {
        let say = |status: &str| format!(r#"{{"progress":{{"status":"{status}","percent":50}}}}"#);
        let socket = slow_provider(
            "budget",
            4000,
            vec![
                (10, say("Thinking")),
                (1300, r#"{"text":"So we go."}"#.to_owned()),
            ],
        );
        let (tracker, mut rx) = tracked();
        let mut slow = pipeline(Some(socket), vec![GraphStep::new("text.cleanup")]).await;
        slow.activity = Some(tracker);
        let started = Instant::now();
        assert_eq!(slow.process("um so we go".into()).await, "So we go.");
        assert!(
            started.elapsed() > STEP_BUDGET,
            "took longer than the default budget"
        );
        let mut seen = Vec::new();
        while let Ok(crate::activity::Out::Activity(json)) = rx.try_recv() {
            seen.push(myna_core::activity::Activity::parse(&json));
        }
        let thinking = seen
            .iter()
            .flatten()
            .find(|a| a.status == "Thinking")
            .unwrap();
        assert_eq!(
            (thinking.text.as_str(), thinking.percent),
            ("Ask AI", Some(50))
        );
        assert!(thinking.skippable);
        assert_eq!(seen.last(), Some(&None), "cleared once the step is over");
    }

    #[tokio::test]
    async fn skipping_a_step_passes_the_text_on_at_once() {
        let socket = slow_provider("skip", 4000, vec![(3000, r#"{"text":"never"}"#.to_owned())]);
        let (tracker, _rx) = tracked();
        let mut slow = pipeline(Some(socket), vec![GraphStep::new("text.cleanup")]).await;
        slow.activity = Some(std::sync::Arc::clone(&tracker));
        let skipper = tokio::spawn(async move {
            while !tracker.skip() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let started = Instant::now();
        assert_eq!(slow.process("um so we go".into()).await, "um so we go");
        assert!(started.elapsed() < Duration::from_secs(2));
        skipper.await.unwrap();
        assert_eq!(
            slow.record.steps[0].skipped.as_deref(),
            Some("skipped by the user")
        );
    }

    #[tokio::test]
    async fn a_cancel_skips_the_step_and_runs_no_more() {
        let socket = slow_provider(
            "cancel",
            4000,
            vec![(3000, r#"{"text":"never"}"#.to_owned())],
        );
        let (tracker, _rx) = tracked();
        let mut slow = pipeline(
            Some(socket),
            vec![
                GraphStep::new("text.cleanup"),
                GraphStep::new("text.cleanup"),
            ],
        )
        .await;
        slow.activity = Some(std::sync::Arc::clone(&tracker));
        tracker.base(Some(Kind::Transcribing));
        let canceller = tokio::spawn({
            let tracker = std::sync::Arc::clone(&tracker);
            async move {
                while !tracker.skip() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                tracker.cancel().set();
            }
        });
        let started = Instant::now();
        assert_eq!(slow.process("um so we go".into()).await, "um so we go");
        canceller.await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(slow.record.steps.len(), 1, "the second step never ran");
        assert!(slow.cancel().unwrap().is_set());
    }

    #[tokio::test]
    async fn escape_twice_before_the_end_delivers_nothing_and_records_a_cancel() {
        use myna_graphs::graphs::{Output, Sink};
        let (tracker, _rx) = tracked();
        let board = std::sync::Arc::new(Board(std::sync::Mutex::default()));
        let board_dyn = std::sync::Arc::clone(&board);
        let mut p = pipeline(None, Vec::new()).await.clipboard(board_dyn);
        let mut graph = Graph::new("s", "S", Vec::new());
        graph.outputs = vec![Output {
            sink: Sink::Clipboard,
            steps: Vec::new(),
        }];
        let path = std::env::temp_dir().join(format!("myna-esc-{}.jsonl", std::process::id()));
        drop(std::fs::remove_file(&path));
        p.graph = tokio::sync::watch::channel(Some(graph)).1;
        p.record_to = Some(path.clone());
        p.history.set(Some(history::DEFAULT_KEEP_SECS));
        p.activity = Some(std::sync::Arc::clone(&tracker));
        p.prepare();
        p.passed("Hello there.");
        tracker.cancel().set();
        p.finished(Ending::Typed, "").await;
        assert!(
            board.0.lock().unwrap().is_empty(),
            "a cancel copies nothing"
        );
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(kept.contains(r#""outcome":"cancelled""#), "{kept}");
        p.prepare();
        p.passed("Next.");
        p.finished(Ending::Typed, "").await;
        assert_eq!(
            *board.0.lock().unwrap(),
            ["Next."],
            "the next dictation is not cancelled"
        );
    }

    #[tokio::test]
    async fn a_step_that_says_nothing_still_reads_as_before() {
        let (tracker, mut rx) = tracked();
        let mut quiet = pipeline(
            Some(provider("quiet", "So we go.")),
            vec![GraphStep::new("text.cleanup")],
        )
        .await;
        quiet.activity = Some(tracker);
        assert_eq!(quiet.process("um so we go".into()).await, "So we go.");
        assert!(rx.try_recv().is_ok(), "the step was published");
    }

    #[tokio::test]
    async fn a_rescan_request_publishes_a_provider_that_came_since() {
        let socket = provider("rescan", "unused");
        let found: std::sync::Arc<std::sync::Mutex<Vec<Source>>> = std::sync::Arc::default();
        let (_, graph) = tokio::sync::watch::channel(None);
        let pipeline = Pipeline::new(graph, Live::new(None), Live::new(None), {
            let found = std::sync::Arc::clone(&found);
            move || found.lock().unwrap().clone()
        });
        assert!(format!("{pipeline:?}").contains("Pipeline"));
        let requests = std::sync::Arc::new(tokio::sync::Notify::new());
        pipeline.rescan_on(std::sync::Arc::clone(&requests));
        let mut catalog = pipeline.catalog();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            catalog.borrow_and_update().served,
            <[myna_graphs::text_wire::Served; 0]>::default()
        );

        found.lock().unwrap().push(Source {
            snap: "myna-text".into(),
            socket,
            voice: false,
        });
        requests.notify_one();
        tokio::time::timeout(Duration::from_secs(5), catalog.changed())
            .await
            .expect("a rescan within 5 s")
            .unwrap();
        assert_eq!(catalog.borrow().served[0].snap, "myna-text");
    }

    /// A provider whose cleanup model needs a component until `installed`
    /// exists beside its socket, and answers every run with "So we go.".
    fn provider_awaiting_a_component(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("myna-awaiting-{}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, installed) = (dir.join("s.sock"), dir.join("installed"));
        let listener = UnixListener::bind(&path).unwrap();
        let there = installed.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let reply = if line.contains("capabilities") {
                    let install = if there.exists() {
                        ""
                    } else {
                        r#","install":"model-x""#
                    };
                    format!(
                        r#"{{"protocol":"myna-text-v1","models":[{{"id":"t","task":"text.cleanup","class":"edit","covers":{{"language":["en"]}}{install}}}]}}"#
                    )
                } else {
                    r#"{"text":"So we go."}"#.to_owned()
                };
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        (path, installed)
    }

    #[tokio::test]
    async fn a_component_installed_under_a_running_session_is_used_without_a_new_one() {
        let (socket, installed) = provider_awaiting_a_component("component");
        let mut running = pipeline(Some(socket), vec![GraphStep::new("text.cleanup")]).await;
        assert_eq!(running.process("um so we go".into()).await, "um so we go");
        std::fs::write(installed, "").unwrap();
        let used = async {
            while running.process("um so we go".into()).await != "So we go." {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(15), used)
            .await
            .expect("the installed component is found");
    }

    async fn pipeline(socket: Option<PathBuf>, steps: Vec<GraphStep>) -> Pipeline {
        let graph = Graph::new("c", "C", steps);
        let (_, graph) = tokio::sync::watch::channel(Some(graph));
        let mut pipeline = Pipeline::new(
            graph,
            Live::new(Some("en".into())),
            Live::new(None),
            move || {
                let socket = socket.iter().cloned();
                let snap = || "myna-text".to_owned();
                socket
                    .map(|socket| Source {
                        snap: snap(),
                        socket,
                        voice: false,
                    })
                    .collect()
            },
        );
        pipeline.prepare();
        let found = pipeline.catalog();
        for _ in 0..200 {
            if !found.borrow().models.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        pipeline
    }

    #[tokio::test]
    async fn a_checked_answer_is_typed_and_a_bad_one_is_not() {
        let tidy = vec![GraphStep::new("text.cleanup")];
        let mut good = pipeline(Some(provider("good", "So we go.")), tidy.clone()).await;
        assert!(good.holds());
        assert_eq!(good.process("um so we go".into()).await, "So we go.");
        let mut bad = pipeline(Some(provider("bad", "So we leave.")), tidy).await;
        assert_eq!(bad.process("um so we go".into()).await, "um so we go");
    }

    #[tokio::test]
    async fn the_language_the_model_heard_routes_the_steps_over_the_setting() {
        let tidy = vec![GraphStep::new("text.cleanup")];
        let mut set = pipeline(Some(provider("setting", "So we go.")), tidy.clone()).await;
        assert_eq!(set.process("um so we go".into()).await, "So we go.");
        assert_eq!(set.record.language, "en");
        let mut heard = pipeline(Some(provider("heard", "So we go.")), tidy).await;
        heard.heard_language("es");
        assert_eq!(
            heard.process("um so we go".into()).await,
            "um so we go",
            "an English-only cleanup does not run on Spanish"
        );
        assert_eq!(heard.record.language, "es");
        heard.prepare();
        assert_eq!(heard.heard, None, "the next dictation starts afresh");
    }

    /// A translator from Japanese that counts the warm-up calls it gets.
    fn warm_counting(name: &str, warms: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-warm-{}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let reply = if line.contains("capabilities") {
                    r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.translate","class":"translate","covers":{"language":["ja"],"to":["en"]}}]}"#.to_owned()
                } else {
                    if line.contains("warm") {
                        warms.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    r#"{"text":"hi"}"#.to_owned()
                };
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        path
    }

    /// A translator from Japanese that answers only once it was warmed,
    /// which takes a moment: a step given the text sooner gives up on it.
    fn slow_to_warm(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-slow-{}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let warmed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let warmed = std::sync::Arc::clone(&warmed);
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut line = String::new();
                    BufReader::new(read).read_line(&mut line).await.unwrap();
                    let reply = if line.contains("capabilities") {
                        r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.translate","class":"translate","covers":{"language":["ja"],"to":["en"]}}]}"#.to_owned()
                    } else if line.contains("warm") {
                        tokio::time::sleep(Duration::from_millis(1500)).await;
                        warmed.store(true, std::sync::atomic::Ordering::SeqCst);
                        r#"{"text":""}"#.to_owned()
                    } else {
                        if !warmed.load(std::sync::atomic::Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_secs(3)).await;
                        }
                        r#"{"text":"hello there"}"#.to_owned()
                    };
                    write
                        .write_all(format!("{reply}\n").as_bytes())
                        .await
                        .unwrap();
                });
            }
        });
        path
    }

    /// A translator from Japanese whose model is cold: it answers a run only
    /// once warmed, which takes a moment, and a run before that takes
    /// longer than any step waits. `installed` names a file whose absence
    /// leaves a component to install; `warms` counts the warm-ups.
    fn cold_translator(
        name: &str,
        installed: Option<PathBuf>,
        warms: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> PathBuf {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = std::env::temp_dir().join(format!("myna-cold-{}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let warmed = std::sync::Arc::new(AtomicBool::new(false));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (warmed, warms, installed) = (
                    std::sync::Arc::clone(&warmed),
                    std::sync::Arc::clone(&warms),
                    installed.clone(),
                );
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut line = String::new();
                    BufReader::new(read).read_line(&mut line).await.unwrap();
                    let reply = if line.contains("capabilities") {
                        let install = if installed.is_none_or(|file| file.exists()) {
                            ""
                        } else {
                            r#","install":"model-x""#
                        };
                        format!(
                            r#"{{"protocol":"myna-text-v1","models":[{{"id":"t","task":"text.translate","class":"translate","covers":{{"language":["ja"],"to":["en"]}}{install}}}]}}"#
                        )
                    } else if line.contains("warm") {
                        warms.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(1500)).await;
                        warmed.store(true, Ordering::SeqCst);
                        r#"{"text":""}"#.to_owned()
                    } else {
                        if !warmed.load(Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_secs(3)).await;
                        }
                        r#"{"text":"hello there"}"#.to_owned()
                    };
                    drop(write.write_all(format!("{reply}\n").as_bytes()).await);
                });
            }
        });
        path
    }

    /// A session in Japanese, begun as a dictation or a captions session
    /// begins, once the providers have answered.
    async fn in_japanese(socket: PathBuf) -> Pipeline {
        let translate = vec![GraphStep::new("text.translate").with("to", "en")];
        let graph = Graph::new("c", "C", translate);
        let (_, graph) = tokio::sync::watch::channel(Some(graph));
        let p = Pipeline::new(
            graph,
            Live::new(Some("ja".into())),
            Live::new(None),
            move || {
                vec![Source {
                    snap: "myna-text".to_owned(),
                    socket: socket.clone(),
                    voice: false,
                }]
            },
        );
        let found = p.catalog();
        for _ in 0..200 {
            if !found.borrow().models.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        p
    }

    const HELLO: &str = "\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}";

    /// The first dictation of the Interpreter logged "text.translate
    /// skipped: provider timed out": the session's warm-up was running
    /// while the text went in, and the step gave up on the loading model.
    #[tokio::test]
    async fn the_first_text_waits_for_the_warm_up_the_session_began_with() {
        let warms = std::sync::Arc::default();
        let mut p = in_japanese(cold_translator("first", None, warms)).await;
        assert_eq!(p.process(HELLO.into()).await, "hello there");
        assert_eq!(p.problem(), None);
    }

    /// A pair installed under a running captions session was never loaded:
    /// the session had begun without it, and every sentence met it cold.
    #[tokio::test]
    async fn a_component_installed_under_a_session_is_warmed_before_the_next_text() {
        let file = std::env::temp_dir().join(format!("myna-cold-installed-{}", std::process::id()));
        drop(std::fs::remove_file(&file));
        let warms = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
        let mut p = in_japanese(cold_translator(
            "installed",
            Some(file.clone()),
            std::sync::Arc::clone(&warms),
        ))
        .await;
        assert_eq!(p.process(HELLO.into()).await, HELLO, "not installed yet");
        assert_ne!(p.missing, <[(String, String); 0]>::default());
        std::fs::write(&file, "").unwrap();
        let used = async {
            while p.process(HELLO.into()).await != "hello there" {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(12), used)
            .await
            .expect("the installed pair is warmed and answers");
        assert_eq!(p.problem(), None);
        assert_eq!(warms.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A step that did not answer has its models warmed, once, however
    /// they came to be cold.
    #[tokio::test]
    async fn a_step_that_did_not_answer_has_its_models_warmed_again() {
        let warms = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
        let mut p = in_japanese(cold_translator(
            "silent",
            None,
            std::sync::Arc::clone(&warms),
        ))
        .await;
        // Let the session's own warm-up end and forget it, as a provider
        // that restarted would have forgotten the model.
        p.loaded().await;
        assert_eq!(warms.load(std::sync::atomic::Ordering::SeqCst), 1);
        p.silent = true;
        assert_eq!(p.process(HELLO.into()).await, "hello there");
        assert_eq!(warms.load(std::sync::atomic::Ordering::SeqCst), 2);
        p.silent = true;
        p.process(HELLO.into()).await;
        assert_eq!(
            warms.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "not again within a few seconds"
        );
    }

    #[tokio::test]
    async fn the_first_sentence_waits_for_the_route_it_was_heard_in_to_load() {
        let translate = vec![GraphStep::new("text.translate").with("to", "en")];
        let mut p = pipeline(Some(slow_to_warm("ja")), translate).await;
        p.heard_language("ja");
        assert_eq!(
            p.process("\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}".into())
                .await,
            "hello there"
        );
    }

    /// While the route heard loads, a draft shows as heard and says nothing
    /// of it: the notice flashed on every video until the model was warm.
    #[tokio::test]
    async fn a_draft_during_the_load_shows_as_heard_without_a_notice() {
        let translate = vec![GraphStep::new("text.translate").with("to", "en")];
        let mut p = pipeline(Some(slow_to_warm("draft")), translate).await;
        p.heard_language("ja");
        let began = Instant::now();
        let draft = "\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}";
        assert_eq!(p.process_draft(draft.into()).await, draft);
        assert!(began.elapsed() < Duration::from_secs(1), "did not wait");
        assert_eq!(p.problem(), None);
        tokio::time::sleep(Duration::from_millis(1800)).await;
        assert_eq!(p.process_draft(draft.into()).await, "hello there");
        assert_eq!(p.problem(), None);
    }

    /// The first sentence of a Japanese video timed out, for the route
    /// from Japanese was only warmed once the language was heard.
    #[tokio::test]
    async fn the_route_for_the_language_heard_is_warmed_when_it_is_heard() {
        let warms = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let translate = vec![GraphStep::new("text.translate").with("to", "en")];
        let mut p = pipeline(
            Some(warm_counting("ja", std::sync::Arc::clone(&warms))),
            translate,
        )
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            warms.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "English: nothing to do"
        );
        p.heard_language("ja");
        for _ in 0..100 {
            if warms.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(warms.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn without_a_model_or_with_the_step_off_text_passes_as_heard() {
        let mut none = pipeline(None, vec![GraphStep::new("text.cleanup")]).await;
        assert_eq!(none.process("um hi".into()).await, "um hi");
        let off = vec![GraphStep {
            on: false,
            ..GraphStep::new("text.cleanup")
        }];
        let mut off = pipeline(Some(provider("off", "hi")), off).await;
        assert!(!off.holds());
        assert_eq!(off.process("um hi".into()).await, "um hi");
    }

    #[tokio::test]
    async fn a_press_runs_the_graph_it_is_given() {
        let mut p = pipeline(None, Vec::new()).await;
        assert!(!p.holds());
        let named = std::sync::Arc::new(std::sync::Mutex::new(None::<Graph>));
        let mut p = std::mem::replace(&mut p, pipeline(None, Vec::new()).await).per_press({
            let named = std::sync::Arc::clone(&named);
            move || named.lock().unwrap().clone()
        });
        p.prepare();
        assert!(!p.holds(), "a press naming none runs none");
        *named.lock().unwrap() = Some(Graph::new(
            "own",
            "Own",
            vec![GraphStep::new("text.cleanup")],
        ));
        p.prepare();
        assert!(p.holds());
    }

    #[tokio::test]
    async fn a_dictation_without_a_graph_is_recorded_as_heard() {
        let mut p = pipeline(None, Vec::new()).await;
        let path = std::env::temp_dir().join(format!("myna-plain-{}.jsonl", std::process::id()));
        drop(std::fs::remove_file(&path));
        p.record_to = Some(path.clone());
        p.history.set(Some(history::DEFAULT_KEEP_SECS));
        p.graph = tokio::sync::watch::channel(None).1;
        p.prepare();
        p.passed("One.");
        p.passed(" Two.");
        p.finished(Ending::Typed, "").await;
        let entries = history::read(&path);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (entries[0].heard.as_str(), entries[0].typed.as_str()),
            ("One. Two.", "One. Two.")
        );
        assert_eq!(entries[0].graph, Default::default());
        std::fs::remove_file(&path).unwrap();
    }

    /// The press's recording goes into the record with its dictation, and
    /// only there: a dictation that is not recorded leaves no file, and the
    /// next press never inherits it.
    #[tokio::test]
    async fn a_recorded_dictation_keeps_its_recording() {
        let dir = std::env::temp_dir().join(format!("myna-taped-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let path = dir.join("history.jsonl");
        let pcm = [1u8, 0, 2, 0];
        let tape = crate::tape::Tape::filled(myna_core::AudioFormat::default(), &pcm);
        let served = Live::new(Some(("myna-parakeet".to_owned(), "cpu".to_owned())));
        let mut p = pipeline(None, Vec::new())
            .await
            .tape(tape.clone())
            .served(served);
        p.record_to = Some(path.clone());
        p.history.set(Some(history::DEFAULT_KEEP_SECS));
        p.graph = tokio::sync::watch::channel(None).1;
        p.prepare();
        p.passed("Hello.");
        p.finished(Ending::Typed, "").await;
        let entries = history::read(&path);
        assert_eq!(
            (entries[0].model.as_str(), entries[0].engine.as_str()),
            ("myna-parakeet", "cpu")
        );
        let saved = history::audio_path(&path, &entries[0]).unwrap();
        assert!(std::fs::read(saved).unwrap().ends_with(&pcm));
        assert_eq!(tape.take(), None, "taken");

        // Heard nothing: no line, so no recording either.
        let tape = crate::tape::Tape::filled(myna_core::AudioFormat::default(), &pcm);
        let mut p = p.tape(tape.clone());
        p.prepare();
        p.finished(Ending::Typed, "").await;
        assert_eq!(history::read(&path).len(), 1);
        assert_eq!(
            std::fs::read_dir(history::audio_dir(&path))
                .unwrap()
                .count(),
            1
        );
        assert_eq!(tape.take(), None, "not left for the next press");
        drop(std::fs::remove_dir_all(&dir));
    }

    #[tokio::test]
    async fn a_rejected_answer_is_recorded_beside_why() {
        let mut p = pipeline(
            Some(provider("rejected", "we should leave")),
            vec![GraphStep::new("text.cleanup")],
        )
        .await;
        let path = std::env::temp_dir().join(format!("myna-rejected-{}.jsonl", std::process::id()));
        drop(std::fs::remove_file(&path));
        p.record_to = Some(path.clone());
        p.history.set(Some(history::DEFAULT_KEEP_SECS));
        p.prepare();
        p.process("we should go".into()).await;
        p.finished(Ending::Typed, "").await;
        let entries = history::read(&path);
        let step = &entries[0].steps[0];
        assert_eq!(step.skipped.as_deref(), Some("NewWord"));
        assert_eq!(step.rejected, "we should leave");
        assert_eq!(step.output, "we should go", "what the step passed on");
        assert_eq!(entries[0].typed, "we should go");
        std::fs::remove_file(&path).unwrap();
    }

    #[tokio::test]
    async fn a_dictation_typed_in_pieces_is_recorded_once() {
        let mut p = pipeline(
            Some(provider("record", "So.")),
            vec![GraphStep::new("text.cleanup")],
        )
        .await;
        let path = std::env::temp_dir().join(format!("myna-record-{}.jsonl", std::process::id()));
        drop(std::fs::remove_file(&path));
        p.record_to = Some(path.clone());
        p.history.set(Some(history::DEFAULT_KEEP_SECS));
        p.prepare();
        p.process("um so".into()).await;
        p.process("uh so".into()).await;
        p.finished(Ending::FocusLost, "and then").await;
        let text = std::fs::read_to_string(&path).unwrap();
        let entries: Vec<Entry> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(entries.len(), 1, "{text}");
        assert_eq!(entries[0].heard, "um so uh so and then");
        assert_eq!(entries[0].typed, "So. So.");
        let [step] = entries[0].steps.as_slice() else {
            panic!("one step for both pieces: {text}");
        };
        assert_eq!(
            (step.input.as_str(), step.output.as_str()),
            ("um so uh so", "So. So.")
        );
        assert_eq!((step.pieces, step.used), (2, 2));
        assert_eq!(entries[0].outcome, Ending::FocusLost);
        p.history.set(None);
        p.prepare();
        p.process("um so".into()).await;
        p.finished(Ending::Typed, "").await;
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "off records nothing"
        );
    }

    /// A scratch folder and an empty file in it, granted as Settings does.
    fn granted(tag: &str, name: &str) -> (PathBuf, PathBuf, myna_graphs::graphs::Sink) {
        let dir = std::env::temp_dir().join(format!("myna-file-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, "").unwrap();
        let sink = myna_graphs::graphs::picked_file(&path, &path);
        (dir, path, sink)
    }

    #[tokio::test]
    async fn a_file_output_saves_the_dictation_and_types_nothing() {
        use myna_graphs::graphs::Output;
        let (dir, path, sink) = granted("saves", "d.txt");
        let mut p = pipeline(None, Vec::new()).await;
        let mut graph = Graph::new("s", "S", Vec::new());
        graph.outputs = vec![Output {
            sink,
            steps: Vec::new(),
        }];
        p.graph = tokio::sync::watch::channel(Some(graph)).1;
        p.record_to = None;
        p.prepare();
        assert!(!p.types());
        p.passed("One.");
        p.passed(" Two.");
        p.finished(Ending::Typed, "").await;
        assert_eq!(p.notice(), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "One. Two.\n");
        std::fs::remove_file(&path).unwrap();
        p.prepare();
        p.passed("Lost?");
        p.finished(Ending::Typed, "").await;
        assert!(p.notice().is_some());
        assert_eq!(p.notice(), None, "told once");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_file_job_types_nothing_saves_its_text_and_reports_back() {
        use crate::files::{FileJob, FileJobs};
        use myna_graphs::graphs::{Output, Sink};
        let (dir, talk, _) = granted("job", "talk.txt");
        let none = dir.join("none.txt");
        std::fs::write(&none, "").unwrap();
        let files = std::sync::Arc::new(FileJobs::default());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        files.announce_on(tx);
        // A dictation setup that types and speaks.
        let mut graph = Graph::new("s", "S", Vec::new());
        graph.outputs = vec![
            Output {
                sink: Sink::Type,
                steps: Vec::new(),
            },
            Output {
                sink: Sink::Speak,
                steps: Vec::new(),
            },
        ];
        let mut p = pipeline(None, Vec::new())
            .await
            .files(std::sync::Arc::clone(&files));
        p.graph = tokio::sync::watch::channel(Some(graph)).1;
        p.record_to = None;
        p.prepare();
        assert!(p.types(), "a press is a dictation");

        let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(files.submit(FileJob {
            setup: "s".into(),
            name: talk.to_string_lossy().into_owned(),
            pcm: read.into(),
        }));
        p.prepare();
        assert!(!p.types(), "a file types nowhere");
        p.passed("One.");
        p.finished(Ending::Typed, "").await;
        assert_eq!(std::fs::read_to_string(&talk).unwrap(), "One.\n");
        let result = rx.try_recv().unwrap();
        assert_eq!(
            (result.name.as_str(), result.ok),
            (talk.to_str().unwrap(), true)
        );

        // The next press is a dictation again; a silent file says so.
        p.prepare();
        let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
        files.submit(FileJob {
            setup: "s".into(),
            name: none.to_string_lossy().into_owned(),
            pcm: read.into(),
        });
        p.prepare();
        p.finished(Ending::Typed, "").await;
        let result = rx.try_recv().unwrap();
        assert!(!result.ok);
        assert_eq!(std::fs::read_to_string(&none).unwrap(), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file job through `outputs`, with the clipboard `board`; the
    /// folder and the text file Settings granted, and the result announced.
    async fn file_job(
        outputs: Vec<myna_graphs::graphs::Sink>,
        board: Option<std::sync::Arc<Board>>,
        tag: &str,
    ) -> (PathBuf, PathBuf, crate::files::FileResult) {
        let (dir, talk, _) = granted(tag, "talk.txt");
        let result = file_job_in(&talk, outputs, board).await;
        (dir, talk, result)
    }

    async fn file_job_in(
        text: &std::path::Path,
        outputs: Vec<myna_graphs::graphs::Sink>,
        board: Option<std::sync::Arc<Board>>,
    ) -> crate::files::FileResult {
        use crate::files::{FileJob, FileJobs};
        use myna_graphs::graphs::Output;
        let files = std::sync::Arc::new(FileJobs::default());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        files.announce_on(tx);
        let mut graph = Graph::new("s", "S", Vec::new());
        graph.outputs = outputs
            .into_iter()
            .map(|sink| Output {
                sink,
                steps: Vec::new(),
            })
            .collect();
        let mut p = pipeline(None, Vec::new())
            .await
            .files(std::sync::Arc::clone(&files));
        if let Some(board) = board {
            p = p.clipboard(board);
        }
        p.graph = tokio::sync::watch::channel(Some(graph)).1;
        p.record_to = None;
        let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(files.submit(FileJob {
            setup: "s".into(),
            name: text.to_string_lossy().into_owned(),
            pcm: read.into(),
        }));
        p.prepare();
        p.passed("One.");
        p.finished(Ending::Typed, "").await;
        rx.try_recv().unwrap()
    }

    #[tokio::test]
    async fn a_file_with_only_the_clipboard_is_copied_and_saves_no_text() {
        use myna_graphs::graphs::Sink;
        let board = std::sync::Arc::new(Board(std::sync::Mutex::default()));
        let (dir, talk, result) = file_job(
            vec![Sink::Clipboard],
            Some(std::sync::Arc::clone(&board)),
            "clip",
        )
        .await;
        assert_eq!(*board.0.lock().unwrap(), ["One."]);
        assert_eq!(std::fs::read_to_string(&talk).unwrap(), "");
        assert!(result.ok, "{result:?}");
        assert!(result.copied && result.saved.is_empty() && result.message.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_clipboard_that_fails_saves_the_text_instead_and_says_both() {
        use myna_graphs::graphs::Sink;
        let (dir, talk, result) = file_job(vec![Sink::Clipboard], None, "lost").await;
        assert_eq!(std::fs::read_to_string(&talk).unwrap(), "One.\n");
        assert!(result.ok && !result.copied, "{result:?}");
        assert_eq!(result.saved, [talk.to_str().unwrap()]);
        assert!(result.message.starts_with("Not copied"), "{result:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn the_clipboard_and_a_file_both_get_the_text_and_no_other_file() {
        use myna_graphs::graphs::Sink;
        let board = std::sync::Arc::new(Board(std::sync::Mutex::default()));
        let (dir, notes, sink) = granted("both", "notes.md");
        let talk = dir.join("talk.txt");
        std::fs::write(&talk, "").unwrap();
        let result = file_job_in(
            &talk,
            vec![Sink::Clipboard, sink],
            Some(std::sync::Arc::clone(&board)),
        )
        .await;
        assert_eq!(*board.0.lock().unwrap(), ["One."]);
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), "One.\n");
        assert_eq!(std::fs::read_to_string(&talk).unwrap(), "");
        assert!(result.ok && result.copied && result.message.is_empty());
        assert_eq!(result.saved, [notes.to_str().unwrap()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_saved_anywhere_is_not_ok() {
        use myna_graphs::graphs::Sink;
        let (dir, talk, _) = granted("nowhere", "talk.txt");
        std::fs::remove_file(&talk).unwrap();
        // The granted text file is gone, so the job reports it.
        let result = file_job_in(&talk, vec![Sink::Clipboard], None).await;
        assert!(!result.ok && result.saved.is_empty() && !result.copied);
        assert!(result.message.starts_with("Not copied"), "{result:?}");
        assert!(result.message.contains(". Not saved"), "{result:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_voice_follows_a_translation() {
        use myna_graphs::graphs::GraphStep;
        let pair = Implementation {
            task: "text.translate".into(),
            class: text::Class::Translate,
            accepts: Tongue::parse("en"),
            produces: Tongue::parse("fr"),
            installed: true,
            latency_ms: 1,
            quality: 500,
        };
        let mut graph = Graph::new(
            "t",
            "T",
            vec![GraphStep::new("text.translate").with("to", "fr")],
        );
        let impls = [pair];
        assert_eq!(spoken_language(&graph, Some("en"), &impls), "fr");
        assert_eq!(spoken_language(&graph, Some("en"), &[]), "en");
        graph.language = "en-GB".into();
        assert_eq!(spoken_language(&graph, Some("de"), &impls), "fr");
        graph.steps.clear();
        assert_eq!(spoken_language(&graph, Some("de"), &impls), "en");
    }

    #[tokio::test]
    async fn a_read_aloud_output_without_steps_reads_what_was_typed() {
        use myna_graphs::graphs::{Output, Sink};
        let mut graph = Graph::new("s", "S", Vec::new());
        graph.outputs = vec![
            Output::default(),
            Output {
                sink: Sink::Speak,
                steps: vec![],
            },
        ];
        let said = for_speaking(&graph, Some("de"), &Catalog::default(), "Hallo.").await;
        assert_eq!(said, ("Hallo.".to_owned(), "de".to_owned()));
        graph.outputs[1].steps = vec![GraphStep::new("text.translate").with("to", "fr")];
        let said = for_speaking(&graph, Some("de"), &Catalog::default(), "Hallo.").await;
        assert_eq!(
            said,
            ("Hallo.".to_owned(), "de".to_owned()),
            "a step that cannot run leaves it"
        );
    }

    struct Voice(
        std::sync::Mutex<Vec<String>>,
        bool,
        std::sync::atomic::AtomicUsize,
    );

    #[async_trait]
    impl Speaker for Voice {
        fn hush(&self) {
            self.2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }

        async fn speak(
            &self,
            text: &str,
            _language: Option<&str>,
            _voice: Option<&str>,
        ) -> Result<(), myna_platform::speech::SpeakError> {
            if self.1 {
                return Err(myna_platform::speech::SpeakError::Unavailable("x".into()));
            }
            self.0.lock().unwrap().push(text.into());
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_new_dictation_hushes_the_reading() {
        let voice = std::sync::Arc::new(Voice(
            std::sync::Mutex::default(),
            false,
            std::sync::atomic::AtomicUsize::default(),
        ));
        let voice_dyn = std::sync::Arc::clone(&voice);
        let mut p = pipeline(None, Vec::new()).await.speaker(voice_dyn);
        let hushes = || voice.2.load(std::sync::atomic::Ordering::SeqCst);
        let before = hushes();
        p.prepare();
        assert_eq!(hushes(), before + 1);
    }

    #[tokio::test]
    async fn a_read_aloud_output_speaks_after_the_end_and_is_recorded() {
        use myna_graphs::graphs::{Output, Sink};
        let voice = std::sync::Arc::new(Voice(
            std::sync::Mutex::default(),
            false,
            std::sync::atomic::AtomicUsize::default(),
        ));
        let voice_dyn = std::sync::Arc::clone(&voice);
        let mut p = pipeline(None, Vec::new()).await.speaker(voice_dyn);
        let mut graph = Graph::new("s", "S", Vec::new());
        graph.outputs = vec![Output {
            sink: Sink::Speak,
            steps: Vec::new(),
        }];
        let path = std::env::temp_dir().join(format!("myna-speak-{}.jsonl", std::process::id()));
        drop(std::fs::remove_file(&path));
        p.graph = tokio::sync::watch::channel(Some(graph)).1;
        p.record_to = Some(path.clone());
        p.history.set(Some(history::DEFAULT_KEEP_SECS));
        p.prepare();
        assert!(!p.types(), "only speaking types nothing");
        p.passed("One.");
        assert!(voice.0.lock().unwrap().is_empty(), "not before the end");
        p.finished(Ending::Typed, "").await;
        assert_eq!(*voice.0.lock().unwrap(), ["One."]);
        assert_eq!(p.notice(), None);
        p.prepare();
        p.passed("Cancelled.");
        p.finished(Ending::Cancelled, "").await;
        assert_eq!(voice.0.lock().unwrap().len(), 1, "a cancel speaks nothing");

        let mute = std::sync::Arc::new(Voice(
            std::sync::Mutex::default(),
            true,
            std::sync::atomic::AtomicUsize::default(),
        ));
        p = p.speaker(mute);
        p.prepare();
        p.passed("Two.");
        p.finished(Ending::Typed, "").await;
        assert!(p.notice().unwrap().starts_with("Not spoken"));
        let mut entries = history::read(&path);
        entries.reverse();
        assert_eq!(entries.len(), 3, "a failed speak keeps the dictation");
        assert!(entries[0].delivered[0].ok);
        assert!(entries[1].delivered.is_empty(), "a cancel delivers nothing");
        assert_eq!(entries[2].typed, "Two.");
        assert_eq!(entries[2].delivered[0].output, "speak");
        assert!(!entries[2].delivered[0].ok);
        std::fs::remove_file(&path).unwrap();
    }

    struct Board(std::sync::Mutex<Vec<String>>);

    #[async_trait]
    impl Clipboard for Board {
        async fn set_text(
            &self,
            text: &str,
        ) -> Result<(), myna_platform::clipboard::ClipboardError> {
            self.0.lock().unwrap().push(text.into());
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_clipboard_output_copies_after_the_end_and_types_nothing() {
        use myna_graphs::graphs::{Output, Sink};
        let board = std::sync::Arc::new(Board(std::sync::Mutex::default()));
        let board_dyn = std::sync::Arc::clone(&board);
        let mut p = pipeline(None, Vec::new()).await.clipboard(board_dyn);
        let mut graph = Graph::new("s", "S", Vec::new());
        graph.outputs = vec![Output {
            sink: Sink::Clipboard,
            steps: Vec::new(),
        }];
        let path = std::env::temp_dir().join(format!("myna-clip-{}.jsonl", std::process::id()));
        drop(std::fs::remove_file(&path));
        p.graph = tokio::sync::watch::channel(Some(graph)).1;
        p.record_to = Some(path.clone());
        p.history.set(Some(history::DEFAULT_KEEP_SECS));
        p.prepare();
        assert!(!p.types(), "only copying types nothing");
        p.passed("One.");
        assert!(board.0.lock().unwrap().is_empty(), "not before the end");
        p.finished(Ending::Typed, "").await;
        assert_eq!(*board.0.lock().unwrap(), ["One."]);
        assert_eq!(p.notice(), None);
        p.prepare();
        p.passed("Cancelled.");
        p.finished(Ending::Cancelled, "").await;
        assert_eq!(board.0.lock().unwrap().len(), 1, "a cancel copies nothing");

        let mut p = pipeline(None, Vec::new()).await;
        p.graph = tokio::sync::watch::channel(Some(Graph {
            outputs: vec![Output {
                sink: Sink::Clipboard,
                steps: Vec::new(),
            }],
            ..Graph::new("s", "S", Vec::new())
        }))
        .1;
        p.record_to = Some(path.clone());
        p.history.set(Some(history::DEFAULT_KEEP_SECS));
        p.prepare();
        p.passed("Two.");
        p.finished(Ending::Typed, "").await;
        assert!(p.notice().unwrap().starts_with("Not copied"));
        let entries = history::read(&path);
        assert_eq!(entries.len(), 3, "a failed copy keeps the dictation");
        assert_eq!(entries[0].delivered[0].output, "clipboard");
        assert!(!entries[0].delivered[0].ok);
        std::fs::remove_file(&path).unwrap();
    }
}
