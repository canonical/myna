//! The active graph, run on each piece of text bound for the field.
//!
//! What the connected providers serve is asked again at every press, in the
//! background, and each piece is routed afresh through what was found, so
//! installing a model changes the next dictation without a restart.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use gettextrs::gettext;
use myna_core::activity::Kind;
use myna_core::packaging::Packaging;
use myna_graphs::graphs::Graph;
use myna_platform::clipboard::Clipboard;
use myna_platform::speech::Speaker;
use myna_settings::history::{self, Entry, Outcome as Ending};

use crate::Progress;
use crate::activity::{Cancel, Ending as Wait, Tracker};
use crate::deliver;
use crate::live::Live;
use crate::text::{Catalog, Source, scan};

#[cfg(test)]
mod tests;

pub use crate::text::{STEP_BUDGET, steps};

use crate::text::{
    CATALOG_WAIT, LOOK_AGAIN_EVERY, WARM_WITHIN, for_speaking, missing, process, publish,
    step_label, warm,
};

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

    /// `text` was typed as heard, without being held for processing: what
    /// the flush added to the dictation, joined to the text before it.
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
    /// A different language the model reported once since `heard`: it takes
    /// over when reported again, so one odd window does not turn the steps off.
    changing: Option<String>,
    /// The language last detected, kept past the dictation for text that
    /// names none, such as "period." said alone.
    recent: Option<(String, Instant)>,
    /// The system language when it is not the session's, for a test.
    system: Option<String>,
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
    /// How this process is packaged: a confined one writes outputs only
    /// where its sandbox allows.
    packaging: Packaging,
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
        let mut pipeline = Self::unprepared(graph, language, history, sources);
        pipeline.prepare();
        pipeline
    }

    /// The steps of a captions `graph`. Not prepared: every captions
    /// session prepares it as it starts, so doing it here too would ask
    /// the providers and warm their models again. It knows its graph, so
    /// [`holds`](Processor::holds) answers before the first session.
    pub fn for_captions(
        graph: Graph,
        language: Live<Option<String>>,
        sources: impl Fn() -> Vec<Source> + Send + Sync + 'static,
    ) -> Self {
        let mut pipeline = Self::unprepared(
            tokio::sync::watch::channel(None).1,
            language,
            Live::new(None),
            sources,
        );
        pipeline.started = (Some(graph.clone()), pipeline.language.get());
        pipeline.per_press(move || Some(graph.clone()))
    }

    fn unprepared(
        graph: tokio::sync::watch::Receiver<Option<Graph>>,
        language: Live<Option<String>>,
        history: Live<Option<u64>>,
        sources: impl Fn() -> Vec<Source> + Send + Sync + 'static,
    ) -> Self {
        Self {
            graph,
            per_press: None,
            language,
            sources: std::sync::Arc::new(sources),
            catalog: std::sync::Arc::new(tokio::sync::watch::Sender::new(Catalog::default())),
            started: (None, None),
            heard: None,
            changing: None,
            recent: None,
            system: None,
            history,
            record: Entry::default(),
            record_to: history::path(),
            speaker: std::sync::Arc::new(crate::voice::VoiceSpeech::new(None)),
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
            packaging: Packaging::default(),
        }
    }

    /// The packaging this process runs in; native unless said.
    #[must_use]
    pub fn packaging(mut self, packaging: Packaging) -> Self {
        self.packaging = packaging;
        self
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
                publish(&catalog, scan(&sources()).await);
            }
        });
    }

    /// What the providers served when last asked, and each change.
    pub fn catalog(&self) -> tokio::sync::watch::Receiver<Catalog> {
        self.catalog.subscribe()
    }
}

/// How long a detected language stands for text that names none.
const RECENT_FOR: Duration = Duration::from_secs(300);

impl Pipeline {
    /// The language detected in the last few minutes, any dictation of this
    /// pipeline: one word or a spoken command says nothing of its own.
    fn recently_heard(&self) -> Option<String> {
        self.recent
            .as_ref()
            .filter(|(_, at)| at.elapsed() < RECENT_FOR)
            .map(|(language, _)| language.clone())
    }

    /// The steps run on `text`; `record` keeps it in the dictation's record.
    async fn through(&mut self, text: String, record: bool) -> String {
        let (Some(graph), setting) = &self.started.clone() else {
            return text;
        };
        let language = &Some(
            self.heard
                .clone()
                .or_else(|| self.recently_heard())
                .or_else(|| setting.clone().filter(|l| !l.is_empty()))
                .unwrap_or_else(|| {
                    self.system
                        .clone()
                        .unwrap_or_else(|| myna_settings::language::spoken(None))
                }),
        );
        // The providers are asked when a dictation starts; text that comes
        // before they have answered waits a moment rather than skip its steps.
        if self.catalog.borrow().models.is_empty() && !(self.sources)().is_empty() {
            let mut found = self.catalog.subscribe();
            drop(myna_clock::timeout(CATALOG_WAIT, found.changed()).await);
        }
        self.warm_what_changed(graph, language.as_deref());
        // Text that is kept waits for the models of the language just heard,
        // which a step would otherwise give up on while they load.
        if let Some(warming) = self.warming.take_if(|_| record) {
            drop(myna_clock::timeout(WARM_WITHIN, warming).await);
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
        let done = process(
            graph,
            language.as_deref(),
            &catalog,
            &text,
            self.activity.as_deref().map(|a| -> &dyn Progress { a }),
        )
        .await;
        (self.skipped, self.missing, self.silent) = (done.skipped, done.missing, done.silent);
        if !self.missing.is_empty() {
            self.look_again();
        }
        let (text, trace) = (done.text, done.trace);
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
            publish(&catalog, scan(&sources).await);
        });
    }

    fn delivering(&self, to_do: bool, name: &str) {
        if let (Some(activity), true) = (&self.activity, to_do) {
            activity.begin(Kind::Delivering, name);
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
        self.changing = None;
        self.record = Entry::default();
        if let Some(activity) = &self.activity {
            activity.begin_dictation();
            activity.file(self.file.is_some());
        }
        let (sources, catalog) = ((self.sources)(), std::sync::Arc::clone(&self.catalog));
        let (graph, language) = self.started.clone();
        self.warming = Some(tokio::spawn(async move {
            let found = scan(&sources).await;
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
            self.changing = None;
            return;
        }
        if self.heard.is_some() && self.changing.as_deref() != Some(language) {
            self.changing = Some(language.to_owned());
            return;
        }
        self.changing = None;
        self.heard = Some(language.to_owned());
        self.recent = Some((language.to_owned(), Instant::now()));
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
        self.record.heard.push_str(text);
        self.record.typed.push_str(text);
    }

    fn unreachable(&self) -> Option<String> {
        self.started
            .0
            .as_ref()
            .and_then(|graph| deliver::unreachable(graph, self.packaging.confined()))
    }

    /// One entry for the whole dictation, however many pieces it was typed
    /// in, with or without a graph.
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
            self.deliver_outputs(&mut entry).await;
            // A chosen setup whose step is not installed typed the words as
            // heard: the person is told, not left to think it ran.
            if self.notice.is_none() && !self.missing.is_empty() {
                self.notice = self.problem();
            }
        }
        // A file transcription is not a dictation: it has no model on the
        // record (the file pipeline is not told which one served it) and
        // stays out of Past dictations.
        let file_job = self.file.is_some();
        self.finish_file_job(ending, &entry);
        if !file_job {
            self.record_history(ending, entry, audio);
        }
    }
}

impl Pipeline {
    async fn deliver_outputs(&mut self, entry: &mut Entry) {
        let Some(graph) = self.started.0.clone() else {
            return;
        };
        let mut report = deliver::save(&graph, &entry.typed, self.packaging.confined());
        self.delivering(deliver::copies(&graph, &entry.typed), &gettext("Clipboard"));
        let copied = match &self.clipboard {
            Some(clipboard) => deliver::copy(clipboard.as_ref(), &graph, &entry.typed).await,
            None => deliver::copy(&NoClipboard, &graph, &entry.typed).await,
        };
        self.delivered(&copied);
        report.delivered.extend(copied.delivered);
        report.notice = report.notice.or(copied.notice);
        let catalog = self.catalog.borrow().clone();
        let (heard, spoken_in) =
            for_speaking(&graph, self.started.1.as_deref(), &catalog, &entry.typed).await;
        self.delivering(deliver::speaks(&graph, &heard), &gettext("Read aloud"));
        let spoken = deliver::speak(self.speaker.as_ref(), &graph, Some(&spoken_in), &heard).await;
        self.delivered(&spoken);
        report.delivered.extend(spoken.delivered);
        report.notice = report.notice.or(spoken.notice);
        if let Some(name) = &self.file {
            // A transcript is never lost: when no output took it, it goes to
            // the text file named after the recording — unless that exact file
            // was already tried and failed.
            let lost = !report.delivered.iter().any(|d| d.ok);
            let already_tried = report
                .delivered
                .iter()
                .any(|d| d.output == format!("file:{name}"));
            if lost && !already_tried && !entry.typed.trim().is_empty() {
                let mut own = graph.clone();
                own.outputs = vec![crate::files::own(name)];
                let saved = deliver::save(&own, &entry.typed, self.packaging.confined());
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

    fn finish_file_job(&mut self, ending: Ending, entry: &Entry) {
        let Some((files, _)) = self.files.as_ref().zip(self.file.take()) else {
            return;
        };
        let mut saved: Vec<String> = entry
            .delivered
            .iter()
            .filter(|d| d.ok)
            .filter_map(|d| d.output.strip_prefix("file:"))
            .map(str::to_owned)
            .collect();
        saved.dedup();
        let copied = entry
            .delivered
            .iter()
            .any(|d| d.ok && d.output == "clipboard");
        let message = if ending == Ending::Cancelled {
            gettext("Cancelled")
        } else if entry.typed.trim().is_empty() {
            if files.took_the_grace() {
                gettext("Stopped before the speech model answered; nothing was saved")
            } else {
                gettext("No speech found")
            }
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

    fn record_history(
        &self,
        ending: Ending,
        mut entry: Entry,
        audio: Option<(myna_core::AudioFormat, Vec<u8>)>,
    ) {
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
