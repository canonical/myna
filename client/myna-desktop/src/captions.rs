//! Live captions: a captions graph that is switched on listens to its source
//! for as long as it is on and publishes what it hears as a running
//! transcript, which a caption window shows.
//!
//! Beside dictation, never through it: a caption graph gets its own backend
//! sessions (see [`CaptionSessions`]) and its own capture, so the controller,
//! the indicator and the cues are untouched. Only applications run; a
//! microphone source says why it does not. A source that goes away (a tab
//! closed) is waited for and followed to its next node.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::captions_speech::Reader;
use gettextrs::gettext;
use myna_audio::{AudioNode, NodeKind, Resolved, Target, TargetKind, resolve};
use myna_core::Segment;
use myna_core::diarization::{CaptionSpeakerTurn, SpeakerTurn, align_caption_turns};
use myna_core::transcript::{Revisions, Transcript};
use myna_graphs::graphs::{Graph, Graphs, Kind, Sink, Source};
use myna_orchestrator::{BackendError, OrchestratorEvent, SessionOutcome};
use myna_platform::speech::Speaker;
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::captions_file::Lines;
use crate::captions_steps::Steps;
use crate::captions_steps::closed_sentences;
use crate::controller::Session;
use crate::process::pipeline::{Processor, Unprocessed};

/// How a captions session is timed.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// A session is ended and the next one started after this long, so one
    /// never grows without bound; the transcript carries on across it.
    pub rotate: Duration,
    /// How long after a failure before the next attempt.
    pub retry: Duration,
    /// How long after a clean end before the next session.
    pub gap: Duration,
    /// How long an ending session may take to say its last words.
    pub drain: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            rotate: Duration::from_secs(10 * 60),
            retry: Duration::from_secs(5),
            gap: Duration::from_secs(1),
            drain: Duration::from_secs(5),
        }
    }
}

/// What a caption is doing, for its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// A session is starting; the model may be loading.
    Starting,
    /// Listening to the source.
    Listening,
    /// The source is not there; waiting for it.
    Waiting,
    /// The session failed and will be tried again.
    Failed,
    /// The graph cannot run, and `message` says why.
    Unavailable,
}

/// One captions graph as its window shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Caption {
    pub id: String,
    pub name: String,
    pub status: Status,
    /// Why, when the status is not simply listening.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// The app or device the captions follow.
    pub source: String,
    /// The stream's own name (a tab, a track), empty when it has none.
    pub stream: String,
    /// The transcript so far; text from `stable` on is still a guess.
    pub text: String,
    pub stable: usize,
    /// A step that cannot run, said once beside the words, which show as
    /// heard.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notice: String,
    /// Why the words cannot be saved to the setup's File outputs, while they
    /// cannot: for Settings to offer the fix; the overlay says it as part
    /// of `notice`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub save: String,
    /// Sound is flowing from the source, so a window may be showing this.
    /// Not while the source is paused or closed, or only silent.
    pub playing: bool,
    /// Speaker turns mapped onto settled words (`text[..stable]`). Omitted when
    /// speaker labels are off or no turns are known yet, so older shells ignore
    /// this field cleanly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<CaptionSpeakerTurn>,
    /// The setup has Captions on screen among its outputs: without it the
    /// overlay stays down and the words only go to the other outputs.
    pub overlay: bool,
}

/// What the captions are, published as the `Captions` property.
#[derive(Debug, Clone, Default)]
pub struct Board {
    captions: Arc<watch::Sender<Vec<Caption>>>,
}

impl Board {
    pub fn subscribe(&self) -> watch::Receiver<Vec<Caption>> {
        self.captions.subscribe()
    }

    pub fn snapshot(&self) -> Vec<Caption> {
        self.captions.borrow().clone()
    }

    fn put(&self, caption: Caption) {
        self.captions.send_if_modified(|all| {
            match all.iter_mut().find(|c| c.id == caption.id) {
                Some(slot) if *slot == caption => return false,
                Some(slot) => *slot = caption,
                None => all.push(caption),
            }
            true
        });
    }

    fn remove(&self, id: &str) {
        self.captions.send_if_modified(|all| {
            let before = all.len();
            all.retain(|c| c.id != id);
            all.len() != before
        });
    }
}

/// Every setup's caption as `CaptionStatus` carries them: Settings reads how
/// each is doing, whether it is on screen or not.
pub fn to_json(captions: &[Caption]) -> String {
    serde_json::json!({ "captions": captions }).to_string()
}

/// The captions as `Captions` carries them, for the overlays: only the setups
/// that have Captions on screen. The flag in each is not enough: a shell
/// extension from before it draws every entry it finds, so a setup that is
/// not to be drawn is not there.
pub fn overlay_json(captions: &[Caption]) -> String {
    let shown: Vec<&Caption> = captions.iter().filter(|c| c.overlay).collect();
    serde_json::json!({ "captions": shown }).to_string()
}

/// Starts the backend session a captions graph listens through.
pub trait CaptionSessions: Send + Sync + 'static {
    /// A session for `graph` capturing from `target`, forwarding its events
    /// on `events`. One that cannot start fails at once, as a dictation's
    /// does.
    fn start(
        &self,
        graph: &Graph,
        target: Target,
        events: mpsc::Sender<OrchestratorEvent>,
    ) -> Session;

    /// Like [`CaptionSessions::start`], also forwarding live speaker turns on
    /// `turns` when `graph.speaker_labels` is enabled and a diarization
    /// provider is connected.
    fn start_diarized(
        &self,
        graph: &Graph,
        target: Target,
        events: mpsc::Sender<OrchestratorEvent>,
        _turns: mpsc::Sender<Vec<SpeakerTurn>>,
    ) -> Session {
        self.start(graph, target, events)
    }

    /// What runs `graph`'s steps on what it hears. Text goes through as
    /// heard when the graph has none, or none that can run.
    fn processor(&self, _graph: &Graph) -> Box<dyn Processor> {
        Box::new(Unprocessed)
    }

    /// What reads `graph`'s finished sentences aloud, when it has a Read
    /// aloud output; the one voice every reader shares, so one waits for
    /// another.
    fn speaker(&self) -> Option<Arc<dyn Speaker>> {
        None
    }
}

/// The captions graphs that are switched on: captions kind, id listed.
pub fn enabled_graphs(graphs: &Graphs, enabled: &[String]) -> Vec<Graph> {
    graphs
        .graphs
        .iter()
        .filter(|g| g.kind == Kind::Captions && enabled.contains(&g.id))
        .cloned()
        .collect()
}

/// Why `source` cannot run as captions, or none when it can. A microphone
/// would listen with no press and no sign of it, which is not settled.
pub fn refusal(source: &Source) -> Option<String> {
    match source {
        Source::DefaultMic | Source::Mic { .. } => {
            Some(gettext("Captions do not listen to a microphone yet."))
        }
        Source::File => Some(gettext("A file is not something captions can follow.")),
        Source::App { .. } => None,
    }
}

fn describe(source: &Source) -> String {
    match source {
        Source::App { name } => name.clone(),
        Source::Mic { node } => node.clone(),
        Source::DefaultMic | Source::File => String::new(),
    }
}

/// Whether `n` is a node `target` names: an application's every stream, one
/// stream by serial, or a microphone.
fn names(n: &AudioNode, target: &Target) -> bool {
    match target.kind {
        TargetKind::App => n.kind == NodeKind::App && n.title == target.value,
        TargetKind::Serial => n.serial.to_string() == target.value,
        TargetKind::Name => n.kind == NodeKind::Mic && n.name == target.value,
    }
}

/// Whether a node `target` names is still in the graph.
fn present(nodes: &[AudioNode], target: &Target) -> bool {
    nodes.iter().any(|n| names(n, target))
}

/// The loudest chunk of a stream that counts as sound: about -60 dBFS, above
/// the noise of a stream that carries nothing.
const SOUND: f32 = 0.001;

/// Whether any node `target` names is processing audio now.
fn running(nodes: &[AudioNode], target: &Target) -> bool {
    nodes.iter().any(|n| n.running && names(n, target))
}

/// A running task that stops with its owner.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run the captions graphs `wanted` names for as long as they stay named:
/// one task each, started when one appears, replaced when it changes and
/// stopped when it goes. Nothing runs while nothing is wanted.
pub async fn serve(
    mut wanted: watch::Receiver<Vec<Graph>>,
    nodes: watch::Receiver<Vec<AudioNode>>,
    sessions: Arc<dyn CaptionSessions>,
    board: Board,
    timing: Timing,
) {
    let mut running: HashMap<String, (Graph, Task)> = HashMap::new();
    loop {
        let want = wanted.borrow_and_update().clone();
        running.retain(|id, (graph, _)| {
            let keep = want.iter().any(|g| g == graph);
            if !keep {
                myna_core::info_log!("captions", "{id}: stopped");
                board.remove(id);
            }
            keep
        });
        for graph in want {
            if running.contains_key(&graph.id) {
                continue;
            }
            myna_core::info_log!("captions", "{}: started", graph.id);
            let task = Task(tokio::spawn(follow(
                graph.clone(),
                nodes.clone(),
                Arc::clone(&sessions),
                board.clone(),
                timing,
            )));
            running.insert(graph.id.clone(), (graph, task));
        }
        if wanted.changed().await.is_err() {
            break;
        }
    }
}

/// How one session ended.
enum End {
    /// Its source went away; the transcript is kept.
    SourceGone,
    /// Its source sent no audio: a paused video, a call on mute. Not a
    /// failure: it is waited for.
    Quiet,
    /// Rotated or ended by the backend.
    Finished,
    Failed(String),
    /// The model does not fit free memory. Trying again in seconds changes
    /// nothing, so it is said once and waited out until the sources move.
    Refused(String),
}

/// Everything one graph's task keeps.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent captions stream tracking flags"
)]
struct Follow {
    graph: Graph,
    nodes: watch::Receiver<Vec<AudioNode>>,
    sessions: Arc<dyn CaptionSessions>,
    board: Board,
    timing: Timing,
    transcript: Transcript,
    items: u32,
    /// The source has been quiet: its status stays waiting until audio
    /// flows again, however many sessions that takes.
    quiet: bool,
    /// Sound is flowing, as the caption says.
    playing: bool,
    /// A session found no audio on a node that said it was running: the next
    /// waits for the node to stop and run again.
    rearm: bool,
    /// What the caption last said, so a change of `playing` can say it again.
    said: Option<(Status, String)>,
    /// How committed words are laid out in the files.
    lines: Lines,
    /// The name of the stream being followed, empty when none is.
    stream: String,
    /// Why the last save failed, said beside the captions and in `save`.
    notice: String,
    /// The graph's steps, run on what is heard; none when it has none.
    steps: Option<Steps>,
    /// The source is gone and its session is saying its last words.
    draining: bool,
    /// The source went since the words shown were heard: the next session
    /// starts with an empty box.
    stale: bool,
    /// Reads the finished sentences aloud, when the setup has Read aloud.
    speech: Option<Reader>,
    /// The language the speech model last reported.
    heard: Option<String>,
    /// Timed words received from the speech backend when speaker labels are on.
    timed_words: Vec<Segment>,
    /// Latest speaker turns from the live diarization provider (RAM-only).
    speaker_turns: Vec<SpeakerTurn>,
}

#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-desktop-monoliths"
)]
async fn follow(
    graph: Graph,
    nodes: watch::Receiver<Vec<AudioNode>>,
    sessions: Arc<dyn CaptionSessions>,
    board: Board,
    timing: Timing,
) {
    let mut run = Follow {
        graph,
        nodes,
        sessions,
        board,
        timing,
        transcript: Transcript::default(),
        items: 0,
        quiet: false,
        playing: false,
        rearm: false,
        said: None,
        lines: Lines::default(),
        stream: String::new(),
        notice: String::new(),
        steps: None,
        draining: false,
        stale: false,
        speech: None,
        heard: None,
        timed_words: Vec::new(),
        speaker_turns: Vec::new(),
    };
    if run.graph.outputs.iter().any(|o| o.sink == Sink::Speak) {
        run.speech = run
            .sessions
            .speaker()
            .map(|speaker| Reader::new(run.graph.clone(), speaker));
    }
    if let Some(why) = refusal(&run.graph.source) {
        run.show(Status::Unavailable, why);
        std::future::pending::<()>().await;
    }
    let processor = run.sessions.processor(&run.graph);
    if processor.holds() {
        let german =
            run.graph.steps.iter().any(|step| {
                step.on && step.params.get("to").is_some_and(|to| to.starts_with("de"))
            });
        run.steps = Some(Steps::spawn(processor, german));
    }
    let steps_said = run.steps.as_ref().map(Steps::updates);
    let spoke = run.speech.as_ref().map(Reader::updates);
    let (mut answers, _joined) = match (steps_said, spoke) {
        (None, None) => (watch::channel(0).1, None),
        (Some(only), None) | (None, Some(only)) => (only, None),
        (Some(mut steps), Some(mut voice)) => {
            let (tx, rx) = watch::channel(0u64);
            let task = Task(tokio::spawn(async move {
                let mut n = 0;
                loop {
                    tokio::select! {
                        stepped = steps.changed() => if stepped.is_err() { break },
                        spoke = voice.changed() => if spoke.is_err() { break },
                    }
                    n += 1;
                    tx.send_replace(n);
                }
            }));
            (rx, Some(task))
        }
    };
    loop {
        let snapshot = run.nodes.borrow_and_update().clone();
        let target = match resolve(&snapshot, &run.graph.source) {
            Resolved::Node(target) => target,
            Resolved::Default | Resolved::Gone => {
                run.stream.clear();
                run.stale = true;
                run.wait_for_play();
                if !run.moved(&mut answers).await {
                    return;
                }
                continue;
            }
        };
        // No model session while nothing plays: it would load a model for
        // silence, and show a box for nothing.
        let flowing = running(&snapshot, &target);
        if !flowing {
            run.rearm = false;
        }
        if !flowing || run.rearm {
            run.stream = stream_of(&snapshot, &target);
            run.wait_for_play();
            if !run.moved(&mut answers).await {
                return;
            }
            continue;
        }
        match run.session(target.clone(), &mut answers).await {
            End::SourceGone => {}
            End::Quiet => {
                run.quiet = true;
                run.rearm = true;
                run.wait_for_play();
            }
            End::Finished => run.pause(run.timing.gap, &mut answers).await,
            End::Failed(message) => {
                run.playing = running(&run.nodes.borrow(), &target);
                run.show(Status::Failed, message);
                run.pause(run.timing.retry, &mut answers).await;
            }
            End::Refused(message) => {
                run.playing = running(&run.nodes.borrow(), &target);
                run.show(Status::Failed, message);
                if !run.moved(&mut answers).await {
                    return;
                }
            }
        }
    }
}

impl Follow {
    /// Wait for the nodes to change, settling the steps' answers meanwhile;
    /// false when they are gone for good.
    async fn moved(&mut self, answers: &mut watch::Receiver<u64>) -> bool {
        loop {
            tokio::select! {
                changed = self.nodes.changed() => return changed.is_ok(),
                Ok(()) = answers.changed() => self.apply(),
            }
        }
    }

    /// Wait `for_how_long`, settling the steps' answers meanwhile.
    async fn pause(&mut self, for_how_long: Duration, answers: &mut watch::Receiver<u64>) {
        let end = tokio::time::sleep(for_how_long);
        tokio::pin!(end);
        loop {
            tokio::select! {
                () = &mut end => return,
                Ok(()) = answers.changed() => self.apply(),
            }
        }
    }

    /// Settle what the steps answered: show it and save it.
    fn apply(&mut self) {
        if let Some(steps) = &mut self.steps {
            let text = steps.apply();
            let out = self.lines.feed(&text);
            self.write(&out);
        }
        if let Some((status, message)) = self.said.clone() {
            self.show(status, message);
        }
    }

    /// Nothing plays on the source: say so, and that no sound flows.
    fn wait_for_play(&mut self) {
        self.playing = false;
        let what = describe(&self.graph.source);
        self.show(
            Status::Waiting,
            gettext("Waiting for {source} to play.").replace("{source}", &what),
        );
    }

    /// Say again what was last said, as sound now flows or has stopped.
    fn set_playing(&mut self, on: bool) {
        if self.playing == on {
            return;
        }
        self.playing = on;
        if let Some((status, message)) = self.said.clone() {
            self.show(status, message);
        }
    }

    fn show(&mut self, status: Status, message: String) {
        self.said = Some((status, message.clone()));
        let (text, stable) = match &mut self.steps {
            Some(steps) => {
                steps.draft(&self.transcript);
                steps.display(&self.transcript)
            }
            None => self.transcript.display(Revisions::Draft),
        };
        let turns = if self.graph.speaker_labels && !self.speaker_turns.is_empty() && stable > 0 {
            let settled = text.get(..stable).unwrap_or("");
            align_caption_turns(settled, &self.timed_words, &self.speaker_turns)
        } else {
            Vec::new()
        };
        self.board.put(Caption {
            id: self.graph.id.clone(),
            name: self.graph.name.clone(),
            source: describe(&self.graph.source),
            stream: self.stream.clone(),
            status,
            message,
            text,
            stable,
            notice: self
                .steps
                .as_ref()
                .and_then(Steps::problem)
                .into_iter()
                .chain(self.speech.as_ref().and_then(Reader::problem))
                .chain((!self.notice.is_empty()).then(|| self.notice.clone()))
                .collect::<Vec<_>>()
                .join("\n"),
            save: self.notice.clone(),
            playing: self.playing,
            turns,
            overlay: self.graph.outputs.iter().any(|o| o.sink == Sink::Captions),
        });
    }

    /// Drop the words of an earlier playback, heard and processed.
    fn forget(&mut self) {
        self.transcript = Transcript::default();
        self.timed_words.clear();
        self.speaker_turns.clear();
        if let Some(steps) = &mut self.steps {
            steps.clear();
        }
    }

    /// One backend session on `target`, until it ends or its source goes.
    #[expect(
        clippy::too_many_lines,
        reason = "pre-existing long function; tracked for burn-down in split-desktop-monoliths"
    )]
    async fn session(&mut self, target: Target, answers: &mut watch::Receiver<u64>) -> End {
        self.items += 1;
        if std::mem::take(&mut self.stale) {
            self.forget();
        }
        let item = self.items.to_string();
        let (events, mut heard) = mpsc::channel::<OrchestratorEvent>(64);
        let (turns_tx, mut turns_rx) = mpsc::channel::<Vec<SpeakerTurn>>(16);
        self.stream = stream_of(&self.nodes.borrow(), &target);
        let Session { run, stop, stats } =
            self.sessions
                .start_diarized(&self.graph, target.clone(), events, turns_tx);
        tokio::pin!(run);
        let mut stats =
            stats.unwrap_or_else(|| watch::channel(myna_audio::AudioStats::default()).1);
        // A failure stays said while its retry opens.
        if let Some(steps) = &self.steps {
            steps.prepare();
        }
        let retrying = matches!(self.said, Some((Status::Failed, _)));
        if !self.quiet && !retrying {
            self.show(Status::Starting, String::new());
        }
        let (opened, mut ready) = (tokio::time::Instant::now(), false);
        let rotate = tokio::time::sleep(self.timing.rotate);
        tokio::pin!(rotate);
        let drain = tokio::time::sleep(Duration::MAX);
        tokio::pin!(drain);
        let (mut rotating, mut open, mut failure) = (false, true, None::<(String, String)>);
        let mut turns_open = self.graph.speaker_labels;
        let mut done = None;
        let mut gone = false;
        let mut refresh = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                turns = turns_rx.recv(), if turns_open => match turns {
                    Some(turns) => {
                        self.speaker_turns = turns;
                        if let Some((status, message)) = self.said.clone() {
                            self.show(status, message);
                        }
                    }
                    None => turns_open = false,
                },
                event = heard.recv(), if open => match event {
                    Some(event) => {
                        if matches!(event, OrchestratorEvent::Ready) && !ready {
                            ready = true;
                            myna_core::info_log!(
                                "captions",
                                "{}: session ready {} ms after it opened",
                                self.graph.id,
                                opened.elapsed().as_millis()
                            );
                        }
                        let flowing = running(&self.nodes.borrow(), &target);
                        if let Some(f) = self.fold(&item, event, flowing) {
                            failure.get_or_insert(f);
                        }
                    }
                    None => open = false,
                },
                result = &mut run, if done.is_none() => done = Some(result),
                () = &mut rotate, if !rotating => {
                    rotating = true;
                    stop.stop();
                    drain.as_mut().reset(tokio::time::Instant::now() + self.timing.drain);
                }
                () = &mut drain => break,
                Ok(()) = answers.changed() => self.apply(),
                // Words held back from a draft are asked for in time.
                _ = refresh.tick(), if self.steps.is_some() => {
                    if let Some(steps) = &mut self.steps {
                        steps.refresh(&self.transcript);
                    }
                    if let Some((status, message)) = self.said.clone() {
                        self.show(status, message);
                    }
                }
                // Sound, the first of a playback or the first after a pause.
                // A chunk trailing a pause is no sound.
                Ok(()) = stats.changed(), if !self.playing => {
                    let peak = stats.borrow_and_update().peak;
                    if peak > SOUND && running(&self.nodes.borrow(), &target) {
                        if self.quiet {
                            self.quiet = false;
                            self.playing = true;
                            self.show(Status::Listening, String::new());
                        } else {
                            self.set_playing(true);
                        }
                    }
                }
                changed = self.nodes.changed() => {
                    if changed.is_err() {
                        return End::SourceGone;
                    }
                    let now = self.nodes.borrow_and_update().clone();
                    if !present(&now, &target) && !gone {
                        myna_core::info_log!("captions", "{}: source gone", self.graph.id);
                        gone = true;
                        self.draining = true;
                        self.stale = true;
                        self.stream.clear();
                        self.wait_for_play();
                        // End the session properly: what it heard last is
                        // finished by the backend, not dropped.
                        if !rotating {
                            rotating = true;
                            stop.stop();
                            drain.as_mut().reset(tokio::time::Instant::now() + self.timing.drain);
                        }
                    }
                    if !gone && self.playing && !running(&now, &target) {
                        self.quiet = true;
                        self.wait_for_play();
                    }
                }
            }
            if done.is_some() && !open {
                break;
            }
        }
        // Whatever the backend left as a draft is what was said.
        self.transcript.commit_draft(&item);
        self.save(true);
        self.draining = false;
        if gone {
            self.break_line();
            return End::SourceGone;
        }
        let failure = failure.or(match done {
            Some(Ok(SessionOutcome::Failed { code, failure })) => Some((code, failure.headline)),
            Some(Err(e)) => Some((String::new(), failed(&e))),
            _ => None,
        });
        match failure {
            // The capture gave up on a source that had sound and still runs
            // (a loaded machine loses audio): listen again. Playing has to be
            // heard anew, so a stream that went silent is tried only once.
            Some((code, _))
                if code == CAPTURE_FAILED
                    && self.playing
                    && running(&self.nodes.borrow(), &target) =>
            {
                self.break_line();
                self.playing = false;
                End::Finished
            }
            // The capture stopped getting audio: the app paused or went
            // quiet, which is no failure of the captions.
            Some((code, _)) if code == CAPTURE_FAILED => {
                self.break_line();
                End::Quiet
            }
            Some((code, headline)) => {
                self.break_line();
                if code == myna_core::ERROR_OUT_OF_MEMORY {
                    End::Refused(headline)
                } else {
                    End::Failed(headline)
                }
            }
            None => End::Finished,
        }
    }

    /// Fold one session event into the transcript and show it; a failure's
    /// code and headline when the event is one. Words that trail a pause
    /// (`flowing` false) are shown, but the source stays paused.
    fn fold(
        &mut self,
        item: &str,
        event: OrchestratorEvent,
        flowing: bool,
    ) -> Option<(String, String)> {
        let heard = matches!(
            event,
            OrchestratorEvent::Final(_)
                | OrchestratorEvent::Unstable(_)
                | OrchestratorEvent::Done(_)
        );
        if heard && !self.draining && flowing {
            self.playing = true;
        }
        let status = match event {
            OrchestratorEvent::Loading => Status::Starting,
            OrchestratorEvent::Final(piece) => {
                myna_core::info_log!(
                    "captions",
                    "{}: the model committed {} words",
                    self.graph.id,
                    piece.split_whitespace().count()
                );
                self.transcript.delta(item, &piece, false);
                self.save(false);
                Status::Listening
            }
            OrchestratorEvent::Unstable(text) => {
                self.transcript.delta(item, &text, true);
                // A voice cannot wait for the model's commit, which comes
                // every 16 s or more: sentences the drafts agree on are
                // said as soon as they are over.
                if self.speech.is_some() && self.transcript.settle_agreed(closed_sentences) {
                    self.save(false);
                }
                Status::Listening
            }
            OrchestratorEvent::Done(text) => {
                if self.transcript.completed(item, &text) {
                    myna_core::info_log!(
                        "captions",
                        "{}: the closing transcript did not line up with the words already saved, so it follows them",
                        self.graph.id
                    );
                }
                self.save(true);
                Status::Listening
            }
            OrchestratorEvent::Error { code, failure } => return Some((code, failure.headline)),
            OrchestratorEvent::Language(language) => {
                self.heard = Some(language.clone());
                if let Some(steps) = &self.steps {
                    steps.language(&language);
                }
                return None;
            }
            OrchestratorEvent::Ready | OrchestratorEvent::Transcribing => Status::Listening,
            OrchestratorEvent::Segments(segs) => {
                if self.graph.speaker_labels {
                    self.timed_words.extend(segs);
                }
                return None;
            }
            OrchestratorEvent::Snippet(_)
            | OrchestratorEvent::AudioDropped
            | OrchestratorEvent::CaptureLost { .. }
            | OrchestratorEvent::Warning { .. } => return None,
        };
        if !flowing {
            if let Some((status, message)) = self.said.clone().filter(|_| heard) {
                self.show(status, message);
            }
            return None;
        }
        // Quiet, a session's start says nothing new: only words, or the
        // audio itself, end the wait.
        if self.quiet && !heard {
            return None;
        }
        self.quiet = false;
        self.show(status, String::new());
        None
    }

    /// Append the words committed since the last call to the graph's File
    /// outputs: the text the overlay was sent, a line per sentence.
    fn save(&mut self, flush: bool) {
        let text = self.transcript.take_committed();
        if let Some(steps) = &mut self.steps {
            steps.feed(&text, flush);
            return;
        }
        let out = self.lines.feed(&text);
        self.write(&out);
    }

    /// End the line in progress: what follows is not the same sentence.
    fn break_line(&mut self) {
        if let Some(steps) = &mut self.steps {
            steps.feed("", true);
        }
        let out = self.lines.end();
        self.write(&out);
    }

    fn write(&mut self, out: &str) {
        let report = crate::process::deliver::write(&self.graph, out);
        if !report.delivered.is_empty() {
            self.notice = report.notice.unwrap_or_default();
        }
        let language = spoken_in(&self.graph, self.heard.as_deref());
        if let Some(speech) = &mut self.speech {
            speech.feed(out, language.as_deref());
        }
    }
}

/// Switched off or edited, a graph's task is dropped mid-session: what it
/// heard of the open sentence still reaches its files.
impl Drop for Follow {
    fn drop(&mut self) {
        self.break_line();
    }
}

/// The language the saved sentences are in: what the last step that
/// translates writes, else what the model reported, else the setup's own.
fn spoken_in(graph: &Graph, heard: Option<&str>) -> Option<String> {
    let translated = graph
        .steps
        .iter()
        .filter(|s| s.on)
        .rev()
        .find_map(|s| s.params.get("to"))
        .map(String::as_str);
    translated
        .or(heard)
        .or(Some(graph.language.as_str()).filter(|l| !l.is_empty()))
        .map(str::to_owned)
}

/// The name of the stream `target` is, empty for a device or none.
fn stream_of(nodes: &[AudioNode], target: &Target) -> String {
    match target.kind {
        TargetKind::Name => String::new(),
        TargetKind::Serial | TargetKind::App => nodes
            .iter()
            .filter(|n| names(n, target))
            .max_by_key(|n| (n.running, n.serial))
            .map(|n| n.media.clone())
            .unwrap_or_default(),
    }
}

/// The code a session fails with when its capture does: for captions, the
/// source stopped sending audio (a paused video), whatever the headline.
const CAPTURE_FAILED: &str = "capture_failed";

/// What a session that never ran says.
fn failed(e: &BackendError) -> String {
    if let BackendError::Resolve(myna_orchestrator::backend::share::ResolveError::Absent(model)) = e
    {
        gettext("This setup needs {model}, which is not connected.").replace("{model}", model)
    } else {
        e.headline()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::StopHandle;
    use myna_graphs::graphs::Output;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn node(serial: u64, kind: NodeKind, name: &str, title: &str) -> AudioNode {
        AudioNode {
            serial,
            kind,
            name: name.into(),
            title: title.into(),
            media: String::new(),
            running: true,
        }
    }

    fn app(serial: u64, name: &str) -> AudioNode {
        node(serial, NodeKind::App, "", name)
    }

    fn captions(id: &str, source: Source) -> Graph {
        Graph {
            kind: Kind::Captions,
            source,
            outputs: vec![Output {
                sink: Sink::Captions,
                steps: vec![],
            }],
            ..Graph::new(id, id, vec![])
        }
    }

    /// What a started session did, for the test to look at.
    #[derive(Default)]
    struct Fake {
        started: Mutex<Vec<(String, Target)>>,
        /// Sessions that are running now: a dropped session leaves.
        live: Arc<AtomicUsize>,
        /// Events each new session sends, then waits to be stopped.
        script: Mutex<Vec<OrchestratorEvent>>,
        /// A session that fails to start, with this error.
        no_model: Mutex<bool>,
        /// The server refuses every session: the model does not fit memory.
        no_memory: Mutex<bool>,
        /// The source sends nothing: each session gets ready, then its
        /// capture faults with no flow, as a paused video's does.
        quiet: Mutex<bool>,
        /// The capture of every running session stops getting audio.
        fault: Arc<std::sync::atomic::AtomicBool>,
        /// Where the newest session's capture level is reported.
        level: Mutex<Option<watch::Sender<myna_audio::AudioStats>>>,
        /// What a session says as it is stopped: its closing transcript.
        on_stop: Mutex<Vec<OrchestratorEvent>>,
        /// A text provider the steps run through, when there is one.
        provider: Mutex<Option<std::path::PathBuf>>,
        /// How long a session waits between the events of its script.
        pace: Mutex<Duration>,
        /// What reads aloud, when a setup has a Read aloud output.
        speaker: Mutex<Option<Arc<dyn Speaker>>>,
    }

    impl Fake {
        /// The newest session's capture hears a chunk this loud.
        fn hear(&self, peak: f32) {
            let level = self.level.lock().unwrap();
            let tx = level.as_ref().expect("a session is running");
            tx.send_modify(|s| s.peak = peak);
        }
    }

    struct Alive(Arc<AtomicUsize>);
    impl Drop for Alive {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl CaptionSessions for Fake {
        fn speaker(&self) -> Option<Arc<dyn Speaker>> {
            self.speaker.lock().unwrap().clone()
        }

        fn processor(&self, graph: &Graph) -> Box<dyn Processor> {
            let Some(socket) = self.provider.lock().unwrap().clone() else {
                return Box::new(Unprocessed);
            };
            let graph = graph.clone();
            let mut pipeline = crate::process::pipeline::Pipeline::new(
                watch::channel(None).1,
                crate::live::Live::new(Some("en".to_owned())),
                crate::live::Live::new(None),
                move || {
                    vec![crate::process::providers::Source {
                        snap: "myna-translation".into(),
                        socket: socket.clone(),
                        voice: false,
                    }]
                },
            )
            .per_press(move || Some(graph.clone()));
            pipeline.prepare();
            Box::new(pipeline)
        }

        fn start(
            &self,
            graph: &Graph,
            target: Target,
            events: mpsc::Sender<OrchestratorEvent>,
        ) -> Session {
            self.started
                .lock()
                .unwrap()
                .push((graph.id.clone(), target));
            let stop = StopHandle::default();
            if *self.no_model.lock().unwrap() {
                let run: crate::controller::SessionRun = Box::pin(async {
                    Err(BackendError::Resolve(
                        myna_orchestrator::backend::share::ResolveError::Absent("nemotron".into()),
                    ))
                });
                return (run, stop).into();
            }
            if *self.no_memory.lock().unwrap() {
                let run: crate::controller::SessionRun = Box::pin(async move {
                    let said = "Not enough free memory to start base@gpu: it needs 3.5 GB.";
                    let failure = myna_orchestrator::failure::out_of_memory(said.into());
                    events
                        .send(OrchestratorEvent::Error {
                            code: myna_core::ERROR_OUT_OF_MEMORY.into(),
                            failure: failure.clone(),
                        })
                        .await
                        .unwrap();
                    Ok(SessionOutcome::Failed {
                        code: myna_core::ERROR_OUT_OF_MEMORY.into(),
                        failure,
                    })
                });
                return (run, stop).into();
            }
            if *self.quiet.lock().unwrap() {
                // Both ways a session reports its capture stopping: an error
                // event, or (a pause mid-speech) only its failed outcome,
                // under "Some audio lost".
                let as_event = self.started.lock().unwrap().len() % 2 == 0;
                let run: crate::controller::SessionRun = Box::pin(async move {
                    let fault = myna_core::CaptureError::NoFlow("no audio".into());
                    events.send(OrchestratorEvent::Ready).await.unwrap();
                    if as_event {
                        let failure = myna_orchestrator::Failure::capture(&fault);
                        events
                            .send(OrchestratorEvent::Error {
                                code: "capture_failed".into(),
                                failure,
                            })
                            .await
                            .unwrap();
                        return Ok(SessionOutcome::Aborted);
                    }
                    Ok(SessionOutcome::Failed {
                        code: "capture_failed".into(),
                        failure: myna_orchestrator::Failure::audio_lost(&fault),
                    })
                });
                return (run, stop).into();
            }
            self.live.fetch_add(1, Ordering::SeqCst);
            let alive = Alive(Arc::clone(&self.live));
            let script = self.script.lock().unwrap().clone();
            let watch = stop.clone();
            let fault = Arc::clone(&self.fault);
            let on_stop = self.on_stop.lock().unwrap().clone();
            let pace = *self.pace.lock().unwrap();
            let (level, stats) = watch::channel(myna_audio::AudioStats::default());
            *self.level.lock().unwrap() = Some(level);
            let run: crate::controller::SessionRun = Box::pin(async move {
                let _alive = alive;
                for event in script {
                    events.send(event).await.unwrap();
                    tokio::time::sleep(pace).await;
                }
                while !watch.is_stopped() {
                    if fault.load(Ordering::SeqCst) {
                        let lost = myna_core::CaptureError::NoFlow("no audio".into());
                        return Ok(SessionOutcome::Failed {
                            code: "capture_failed".into(),
                            failure: myna_orchestrator::Failure::audio_lost(&lost),
                        });
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                for event in on_stop {
                    events.send(event).await.unwrap();
                }
                Ok(SessionOutcome::Completed {
                    transcript: String::new(),
                })
            });
            Session {
                run,
                stop,
                stats: Some(stats),
            }
        }
    }

    struct Rig {
        fake: Arc<Fake>,
        board: Board,
        wanted: watch::Sender<Vec<Graph>>,
        nodes: watch::Sender<Vec<AudioNode>>,
        _task: Task,
    }

    fn rig(nodes: Vec<AudioNode>, graphs: Vec<Graph>) -> Rig {
        rig_saving(nodes, graphs)
    }

    fn rig_saving(nodes: Vec<AudioNode>, graphs: Vec<Graph>) -> Rig {
        let fake = Arc::new(Fake::default());
        let board = Board::default();
        let (wanted, wanted_rx) = watch::channel(graphs);
        let (nodes, nodes_rx) = watch::channel(nodes);
        let sessions = Arc::clone(&fake);
        let task = Task(tokio::spawn(serve(
            wanted_rx,
            nodes_rx,
            sessions,
            board.clone(),
            Timing::default(),
        )));
        Rig {
            fake,
            board,
            wanted,
            nodes,
            _task: task,
        }
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    fn status(rig: &Rig, id: &str) -> Option<Caption> {
        rig.board.snapshot().into_iter().find(|c| c.id == id)
    }

    #[test]
    fn only_switched_on_captions_graphs_are_wanted() {
        let graphs = Graphs {
            graphs: vec![
                captions(
                    "a",
                    Source::App {
                        name: "Firefox".into(),
                    },
                ),
                captions(
                    "b",
                    Source::App {
                        name: "Firefox".into(),
                    },
                ),
                Graph::new("c", "dictation", vec![]),
            ],
            active: None,
        };
        let on = |ids: &[&str]| -> Vec<String> {
            enabled_graphs(
                &graphs,
                &ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
            )
            .into_iter()
            .map(|g| g.id)
            .collect()
        };
        assert_eq!(on(&[]), Vec::<String>::new());
        assert_eq!(on(&["a"]), ["a"]);
        assert_eq!(on(&["c", "gone"]), Vec::<String>::new());
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_enabled_starts_nothing() {
        let rig = rig(vec![app(7, "Firefox")], vec![]);
        settle().await;
        assert!(rig.fake.started.lock().unwrap().is_empty());
        assert_eq!(rig.board.snapshot(), <[Caption; 0]>::default());
    }

    #[tokio::test(start_paused = true)]
    async fn an_enabled_app_graph_starts_a_session_on_the_resolved_node() {
        let rig = rig(
            vec![app(7, "Firefox"), app(8, "Spotify")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Spotify".into(),
                },
            )],
        );
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::Final("Hello".into()),
            OrchestratorEvent::Unstable("there wor".into()),
        ];
        settle().await;
        assert_eq!(
            *rig.fake.started.lock().unwrap(),
            [("talk".to_owned(), Target::app("Spotify"))]
        );
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Listening);
        assert_eq!(caption.text, "Hello there wor");
        assert_eq!(caption.stable, 5);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caption_names_its_source_and_the_stream_it_follows() {
        let mut tab = app(7, "Firefox");
        tab.media = "Old tab".into();
        let rig = rig(
            vec![tab],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(
            (caption.source.as_str(), caption.stream.as_str()),
            ("Firefox", "Old tab")
        );
        rig.nodes.send(vec![]).unwrap();
        settle().await;
        assert_eq!(status(&rig, "talk").unwrap().stream, "");
    }

    #[tokio::test(start_paused = true)]
    async fn a_source_that_goes_stops_the_session_and_says_so_then_follows_the_next() {
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        settle().await;
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 1);
        rig.nodes.send(vec![]).unwrap();
        settle().await;
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 0);
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Waiting);
        assert_eq!(caption.message, "Waiting for Firefox to play.");
        assert_eq!(caption.source, "Firefox");
        rig.nodes.send(vec![app(9, "Firefox")]).unwrap();
        settle().await;
        let started = rig.fake.started.lock().unwrap().clone();
        assert_eq!(started.last().unwrap().1, Target::app("Firefox"));
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 1);
    }

    /// The words of a playback that ended never show beside the next one.
    #[tokio::test(start_paused = true)]
    async fn a_new_stream_after_the_source_went_starts_with_an_empty_box() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("Carrie waits.".into())];
        settle().await;
        assert_eq!(status(&rig, "talk").unwrap().text, "Carrie waits.");
        rig.nodes.send(vec![]).unwrap();
        settle().await;
        let gone = status(&rig, "talk").unwrap();
        assert_eq!(gone.text, "Carrie waits.", "the old words fade, not vanish");
        assert!(!gone.playing);
        *rig.fake.script.lock().unwrap() = vec![];
        rig.nodes.send(vec![app(9, "Firefox")]).unwrap();
        settle().await;
        assert_eq!(status(&rig, "talk").unwrap().text, "");
    }

    /// The same, when the steps hold the processed text.
    #[tokio::test]
    async fn a_new_stream_after_the_source_went_starts_empty_with_steps_too() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() = Some(translator("fresh", "es", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("Carrie waits.".into())];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        until(&rig, "translated", |c| c.text == "[es] Carrie waits.").await;
        rig.nodes.send(vec![]).unwrap();
        until(&rig, "kept while gone", |c| {
            c.text == "[es] Carrie waits." && !c.playing
        })
        .await;
        *rig.fake.script.lock().unwrap() = vec![];
        rig.nodes.send(vec![app(9, "Firefox")]).unwrap();
        until(&rig, "empty", |c| c.text.is_empty()).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(status(&rig, "talk").unwrap().text, "");
    }

    /// A pause is the same playback: its words stay for the sound's return.
    #[tokio::test(start_paused = true)]
    async fn a_pause_keeps_the_words_of_the_playback() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("Carrie waits.".into())];
        settle().await;
        rig.nodes.send(vec![idle(7, "Firefox", "")]).unwrap();
        settle().await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        rig.fake.hear(0.2);
        settle().await;
        assert_eq!(status(&rig, "talk").unwrap().text, "Carrie waits.");
    }

    #[tokio::test(start_paused = true)]
    async fn a_newer_stream_of_the_same_app_does_not_restart_a_running_session() {
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        settle().await;
        rig.nodes
            .send(vec![app(7, "Firefox"), app(9, "Firefox")])
            .unwrap();
        settle().await;
        assert_eq!(rig.fake.started.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_source_that_is_not_there_waits_and_starts_nothing() {
        let rig = rig(
            vec![],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        settle().await;
        assert!(rig.fake.started.lock().unwrap().is_empty());
        assert_eq!(status(&rig, "talk").unwrap().status, Status::Waiting);
    }

    #[tokio::test(start_paused = true)]
    async fn disabling_the_graph_stops_its_session_and_clears_its_caption() {
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        settle().await;
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 1);
        rig.wanted.send(vec![]).unwrap();
        settle().await;
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 0);
        assert_eq!(rig.board.snapshot(), <[Caption; 0]>::default());
    }

    #[tokio::test(start_paused = true)]
    async fn a_microphone_graph_refuses_with_a_reason_and_never_starts() {
        for source in [Source::DefaultMic, Source::Mic { node: "usb".into() }] {
            let rig = rig(
                vec![node(1, NodeKind::Mic, "usb", "USB mic")],
                vec![captions("mic", source)],
            );
            settle().await;
            assert!(rig.fake.started.lock().unwrap().is_empty());
            let caption = status(&rig, "mic").unwrap();
            assert_eq!(caption.status, Status::Unavailable);
            assert_ne!(caption.message, "");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_model_that_is_not_connected_is_said_and_retried() {
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        *rig.fake.no_model.lock().unwrap() = true;
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Failed);
        assert!(caption.message.contains("nemotron"), "{}", caption.message);
        tokio::time::sleep(Timing::default().retry * 2).await;
        assert!(rig.fake.started.lock().unwrap().len() >= 2);
    }

    /// Memory that is short stays short: the refusal is said as the server
    /// worded it and not asked again every few seconds, only when the sources
    /// move.
    #[tokio::test(start_paused = true)]
    async fn a_model_that_does_not_fit_is_said_once_and_not_retried_on_a_timer() {
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        *rig.fake.no_memory.lock().unwrap() = true;
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Failed);
        assert!(caption.message.contains("base@gpu"), "{}", caption.message);
        assert_ne!(caption.message, "Transcription failed");

        tokio::time::sleep(Timing::default().retry * 6).await;
        assert_eq!(rig.fake.started.lock().unwrap().len(), 1);

        *rig.fake.no_memory.lock().unwrap() = false;
        rig.nodes
            .send(vec![app(7, "Firefox"), app(8, "Chrome")])
            .unwrap();
        settle().await;
        assert!(rig.fake.started.lock().unwrap().len() >= 2);
    }

    fn firefox() -> Vec<Graph> {
        vec![captions(
            "talk",
            Source::App {
                name: "Firefox".into(),
            },
        )]
    }

    fn idle(serial: u64, name: &str, media: &str) -> AudioNode {
        AudioNode {
            running: false,
            media: media.into(),
            ..app(serial, name)
        }
    }

    fn playing(rig: &Rig) -> bool {
        status(rig, "talk").unwrap().playing
    }

    /// Login with the app closed, and the app open but never played: no
    /// session, no sound, and the daemon says it waits.
    #[tokio::test(start_paused = true)]
    async fn nothing_playing_costs_no_session_and_says_no_sound_flows() {
        for nodes in [vec![], vec![idle(7, "Firefox", "")]] {
            let rig = rig(nodes, firefox());
            settle().await;
            tokio::time::sleep(Duration::from_secs(30)).await;
            assert!(rig.fake.started.lock().unwrap().is_empty());
            let caption = status(&rig, "talk").unwrap();
            assert_eq!(caption.status, Status::Waiting);
            assert_eq!(caption.message, "Waiting for Firefox to play.");
            assert!(!caption.playing);
        }
    }

    /// A problem is for a person to fix once something plays, so nothing is
    /// tried, and nothing said as playing, while nothing does.
    #[tokio::test(start_paused = true)]
    async fn a_missing_model_is_not_tried_until_something_plays() {
        let rig = rig(vec![idle(7, "Firefox", "")], firefox());
        *rig.fake.no_model.lock().unwrap() = true;
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert!(rig.fake.started.lock().unwrap().is_empty());
        assert!(!playing(&rig));
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Failed);
        assert!(caption.playing, "a node that runs is sound to a problem");
    }

    /// The session opens when the node runs, and a stream that only carries
    /// silence is not playing: the first sound is.
    #[tokio::test(start_paused = true)]
    async fn a_session_opens_when_the_node_runs_and_only_sound_is_playing() {
        let rig = rig(vec![idle(7, "Firefox", "A talk")], firefox());
        settle().await;
        assert_eq!(status(&rig, "talk").unwrap().stream, "A talk");
        assert!(rig.fake.started.lock().unwrap().is_empty());

        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        settle().await;
        assert_eq!(rig.fake.started.lock().unwrap().len(), 1);
        assert!(!playing(&rig), "a running stream says nothing yet");
        rig.fake.hear(0.0);
        settle().await;
        assert!(!playing(&rig), "silence is not sound");
        rig.fake.hear(0.2);
        settle().await;
        assert!(playing(&rig));
    }

    /// Play, pause under five seconds, play: the session carries on.
    #[tokio::test(start_paused = true)]
    async fn a_short_pause_keeps_the_session_and_sound_brings_the_box_back() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        settle().await;
        rig.fake.hear(0.2);
        settle().await;
        assert!(playing(&rig));

        rig.nodes.send(vec![idle(7, "Firefox", "")]).unwrap();
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert!(!caption.playing);
        assert_eq!(caption.status, Status::Waiting);

        tokio::time::sleep(Duration::from_secs(2)).await;
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        rig.fake.hear(0.2);
        settle().await;
        assert!(playing(&rig));
        assert_eq!(status(&rig, "talk").unwrap().status, Status::Listening);
        assert_eq!(rig.fake.started.lock().unwrap().len(), 1);
    }

    /// A loaded backend finishes the words heard before a pause seconds
    /// later, and the capture's last chunks can trail the pause: both are
    /// shown, but the paused source is still what the caption says.
    #[tokio::test(start_paused = true)]
    async fn words_and_sound_trailing_a_pause_keep_it_paused() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        *rig.fake.pace.lock().unwrap() = Duration::from_secs(2);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Final("First.".into()),
            OrchestratorEvent::Unstable(" Second".into()),
            OrchestratorEvent::Final(" Second.".into()),
        ];
        settle().await;
        assert!(playing(&rig));
        rig.nodes.send(vec![idle(7, "Firefox", "")]).unwrap();
        settle().await;
        assert_eq!(status(&rig, "talk").unwrap().status, Status::Waiting);

        rig.fake.hear(0.2);
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Waiting, "a trailing chunk");
        assert!(!caption.playing);

        for _ in 0..2 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let caption = status(&rig, "talk").unwrap();
            assert_eq!(caption.status, Status::Waiting, "{:?}", caption.text);
            assert_eq!(caption.message, "Waiting for Firefox to play.");
            assert!(!caption.playing);
        }
        assert_eq!(status(&rig, "talk").unwrap().text, "First. Second.");
    }

    /// Play, pause, a long wait, play: nothing is opened while paused, and a
    /// session opens as the sound returns.
    #[tokio::test(start_paused = true)]
    async fn a_long_pause_opens_nothing_and_play_opens_a_session() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("First.".into())];
        settle().await;
        assert!(playing(&rig));
        rig.nodes.send(vec![idle(7, "Firefox", "")]).unwrap();
        rig.fake.fault.store(true, Ordering::SeqCst);
        settle().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(
            rig.fake.started.lock().unwrap().len(),
            1,
            "none while paused"
        );
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Waiting);
        assert!(!caption.playing);
        assert_eq!(caption.text, "First.", "the words are kept for the window");

        rig.fake.fault.store(false, Ordering::SeqCst);
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        settle().await;
        assert_eq!(rig.fake.started.lock().unwrap().len(), 2);
        rig.fake.hear(0.2);
        settle().await;
        assert!(playing(&rig));
    }

    /// A capture that lost audio under load ends its session; the source goes
    /// on playing, so the captions have to as well.
    #[tokio::test(start_paused = true)]
    async fn lost_audio_from_a_playing_source_opens_the_next_session() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("First.".into())];
        settle().await;
        rig.fake.hear(0.2);
        settle().await;
        rig.fake.fault.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(50)).await;
        rig.fake.fault.store(false, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(rig.fake.started.lock().unwrap().len(), 2);
        assert_eq!(status(&rig, "talk").unwrap().status, Status::Listening);
    }

    fn tab(serial: u64, media: &str, running: bool) -> AudioNode {
        AudioNode {
            running,
            media: media.into(),
            ..app(serial, "Firefox")
        }
    }

    /// Firefox opens a stream per tab: the silent tab opened first must not
    /// hide the video in the second, whichever runs.
    #[tokio::test(start_paused = true)]
    async fn every_stream_of_an_app_is_followed_and_any_that_runs_plays() {
        let rig = rig(
            vec![tab(7, "Search", false), tab(9, "Video", true)],
            firefox(),
        );
        settle().await;
        assert_eq!(
            *rig.fake.started.lock().unwrap(),
            [("talk".to_owned(), Target::app("Firefox"))]
        );
        assert_eq!(status(&rig, "talk").unwrap().stream, "Video");
        rig.fake.hear(0.2);
        settle().await;
        assert!(playing(&rig), "the second stream carries the sound");
    }

    /// Streams coming and going while the session runs restart nothing; only
    /// the last one going ends it.
    #[tokio::test(start_paused = true)]
    async fn a_stream_closing_keeps_the_session_for_the_others() {
        let rig = rig(
            vec![tab(7, "Search", true), tab(9, "Video", true)],
            firefox(),
        );
        settle().await;
        rig.fake.hear(0.2);
        settle().await;
        rig.nodes.send(vec![tab(9, "Video", true)]).unwrap();
        settle().await;
        assert!(playing(&rig));
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 1);
        rig.nodes
            .send(vec![tab(9, "Video", true), tab(11, "Other", false)])
            .unwrap();
        settle().await;
        assert_eq!(rig.fake.started.lock().unwrap().len(), 1);
        assert!(playing(&rig));
        rig.nodes.send(vec![tab(11, "Other", false)]).unwrap();
        settle().await;
        assert!(!playing(&rig), "nothing of the app runs any more");
    }

    /// A closed tab is a source gone: it is not playing and costs nothing.
    #[tokio::test(start_paused = true)]
    async fn a_closed_tab_stops_the_sound() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        settle().await;
        rig.fake.hear(0.2);
        settle().await;
        assert!(playing(&rig));
        rig.nodes.send(vec![]).unwrap();
        settle().await;
        assert!(!playing(&rig));
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 0);
    }

    /// A daemon started while a video plays follows it at once.
    #[tokio::test(start_paused = true)]
    async fn a_daemon_started_mid_playback_says_playing_with_the_first_words() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Unstable("Hel".into())];
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert!(caption.playing);
        assert_eq!(caption.text, "Hel");
    }

    /// A stream the application keeps running while it sends nothing is one
    /// session, not one every few seconds.
    #[tokio::test(start_paused = true)]
    async fn a_running_stream_that_sends_nothing_is_tried_once() {
        let rig = rig(vec![app(7, "Firefox")], firefox());
        *rig.fake.quiet.lock().unwrap() = true;
        let mut seen = rig.board.subscribe();
        settle().await;
        seen.borrow_and_update();
        let waiting = status(&rig, "talk").unwrap();
        assert_eq!(waiting.status, Status::Waiting);
        assert_eq!(waiting.message, "Waiting for Firefox to play.");
        assert!(!waiting.playing);

        tokio::time::sleep(Duration::from_secs(30)).await;
        assert_eq!(rig.fake.started.lock().unwrap().len(), 1);
        assert!(!seen.has_changed().unwrap(), "the status never moved");

        *rig.fake.quiet.lock().unwrap() = false;
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("Back.".into())];
        rig.nodes.send(vec![idle(7, "Firefox", "")]).unwrap();
        settle().await;
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Listening);
        assert_eq!(caption.text, "Back.");
        assert!(caption.playing);
    }

    /// A captions setup's File output gets every piece heard, a line each,
    /// in the folder dictation saves to.
    #[tokio::test(start_paused = true)]
    async fn a_file_output_gets_every_piece_heard() {
        let home = std::env::temp_dir().join(format!("myna-captions-save-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&home));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("meeting-notes.md"), "").unwrap();
        let graph = saving_graph(&home);
        let rig = rig_saving(vec![app(7, "Firefox")], vec![graph]);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Final("Hello".into()),
            OrchestratorEvent::Final(" there.".into()),
            OrchestratorEvent::Unstable("How are".into()),
            OrchestratorEvent::Final(" How are you?".into()),
            OrchestratorEvent::Final(" Fine and".into()),
        ];
        settle().await;
        let saved = home.join("meeting-notes.md");
        assert_eq!(
            std::fs::read_to_string(&saved).unwrap(),
            "Hello there.\nHow are you?\nFine and",
            "a line per sentence, words as they are committed"
        );
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.message, "", "saved without a word");
        rig.wanted.send(Vec::new()).unwrap();
        settle().await;
        assert_eq!(
            std::fs::read_to_string(&saved).unwrap(),
            "Hello there.\nHow are you?\nFine and\n",
            "switched off, the open sentence is kept"
        );
        drop(std::fs::remove_dir_all(&home));
    }

    fn saving_graph(home: &std::path::Path) -> Graph {
        let mut graph = captions(
            "talk",
            Source::App {
                name: "Firefox".into(),
            },
        );
        graph.outputs.push(Output {
            sink: {
                let file = home.join("meeting-notes.md");
                myna_graphs::graphs::picked_file(&file, &file)
            },
            steps: vec![],
        });
        graph
    }

    /// Records what it is asked to read.
    #[derive(Default)]
    struct Heard {
        said: Mutex<Vec<(String, Option<String>)>>,
    }

    #[async_trait::async_trait]
    impl Speaker for Heard {
        async fn speak(
            &self,
            text: &str,
            language: Option<&str>,
            _voice: Option<&str>,
        ) -> Result<(), myna_platform::speech::SpeakError> {
            self.said
                .lock()
                .unwrap()
                .push((text.to_owned(), language.map(str::to_owned)));
            Ok(())
        }
    }

    fn reading_graph() -> Graph {
        reading_graph_named("talk")
    }

    fn reading_graph_named(id: &str) -> Graph {
        let mut graph = captions(
            id,
            Source::App {
                name: "Firefox".into(),
            },
        );
        graph.outputs.push(Output {
            sink: Sink::Speak,
            steps: vec![],
        });
        graph.voice = Some("es-one".into());
        graph
    }

    /// Read aloud on a captions setup: each finished sentence is spoken, in
    /// the language the model reported, and the open one is not.
    #[tokio::test(start_paused = true)]
    async fn a_read_aloud_output_speaks_each_finished_caption_sentence() {
        let rig = rig(vec![app(7, "Firefox")], vec![reading_graph()]);
        let heard = Arc::new(Heard::default());
        let speaker = Arc::clone(&heard);
        *rig.fake.speaker.lock().unwrap() = Some(speaker);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::Language("en".into()),
            OrchestratorEvent::Final("Hello there. How are".into()),
            OrchestratorEvent::Final(" you? Fine and".into()),
        ];
        settle().await;
        settle().await;
        assert_eq!(
            *heard.said.lock().unwrap(),
            [
                ("Hello there.".to_owned(), Some("en".to_owned())),
                ("How are you?".to_owned(), Some("en".to_owned())),
            ]
        );
    }

    /// A setup with no Read aloud output never asks for a voice: the reader
    /// is only made when one is wanted.
    #[tokio::test(start_paused = true)]
    async fn a_setup_without_read_aloud_reads_nothing_though_a_voice_is_there() {
        let graph = captions(
            "talk",
            Source::App {
                name: "Firefox".into(),
            },
        );
        let rig = rig(vec![app(7, "Firefox")], vec![graph]);
        let heard = Arc::new(Heard::default());
        let speaker = Arc::clone(&heard);
        *rig.fake.speaker.lock().unwrap() = Some(speaker);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::Language("en".into()),
            OrchestratorEvent::Final("Hello there. How are".into()),
            OrchestratorEvent::Final(" you? Fine and".into()),
        ];
        settle().await;
        settle().await;
        assert_eq!(
            status(&rig, "talk").unwrap().text,
            "Hello there. How are you? Fine and"
        );
        assert!(heard.said.lock().unwrap().is_empty());
        assert_eq!(
            Arc::strong_count(&heard),
            2,
            "no reader holds the voice: only the rig and this test do"
        );
    }

    /// Steps that change the words and a voice that reads them are two
    /// things the captions wait on at once: both keep working.
    #[tokio::test]
    async fn a_setup_with_steps_and_a_voice_shows_and_reads_the_steps_words() {
        let mut graph = spanish();
        graph.outputs.push(Output {
            sink: Sink::Speak,
            steps: vec![],
        });
        graph.voice = Some("es-one".into());
        let rig = rig(vec![app(7, "Firefox")], vec![graph]);
        let heard = Arc::new(Heard::default());
        let speaker = Arc::clone(&heard);
        *rig.fake.speaker.lock().unwrap() = Some(speaker);
        *rig.fake.provider.lock().unwrap() = Some(translator("both", "es", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Language("en".into()),
            OrchestratorEvent::Final("Hello there.\n".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        until(&rig, "translated", |c| c.text.contains("[es] Hello there.")).await;
        for _ in 0..200 {
            if !heard.said.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let said = heard.said.lock().unwrap().clone();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].0.contains("Hello there."), "{said:?}");
    }

    /// The voice cannot wait for the model's commit, which comes every 16 s
    /// or more on continuous speech: a sentence the drafts agree on is
    /// spoken at once, and the commit that follows adds only what is new.
    #[tokio::test(start_paused = true)]
    async fn a_sentence_the_drafts_agree_on_is_spoken_before_the_model_commits_it() {
        let rig = rig(vec![app(7, "Firefox")], vec![reading_graph()]);
        let heard = Arc::new(Heard::default());
        let speaker = Arc::clone(&heard);
        *rig.fake.speaker.lock().unwrap() = Some(speaker);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::Language("en".into()),
            OrchestratorEvent::Unstable("Hello there. How are".into()),
            OrchestratorEvent::Unstable("Hello there. How are you? Fine".into()),
            OrchestratorEvent::Unstable("Hello there. How are you? Fine and".into()),
        ];
        settle().await;
        settle().await;
        assert_eq!(
            *heard.said.lock().unwrap(),
            [
                ("Hello there.".to_owned(), Some("en".to_owned())),
                ("How are you?".to_owned(), Some("en".to_owned())),
            ],
            "spoken from the drafts, none committed yet"
        );
    }

    /// The commit that comes later is what was spoken already, and adds
    /// only what is new: nothing is read twice.
    #[tokio::test(start_paused = true)]
    async fn the_commit_after_an_early_reading_adds_only_what_is_new() {
        let rig = rig(vec![app(7, "Firefox")], vec![reading_graph()]);
        let heard = Arc::new(Heard::default());
        let speaker = Arc::clone(&heard);
        *rig.fake.speaker.lock().unwrap() = Some(speaker);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::Language("en".into()),
            OrchestratorEvent::Unstable("Hello there. How are".into()),
            OrchestratorEvent::Unstable("Hello there. How are you? Fine".into()),
            OrchestratorEvent::Unstable("Hello there. How are you? Fine and".into()),
            OrchestratorEvent::Final("Hello there. How are you? Fine and you.".into()),
            OrchestratorEvent::Final(" Good.".into()),
        ];
        settle().await;
        settle().await;
        let said: Vec<String> = heard
            .said
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.0.clone())
            .collect();
        assert_eq!(
            said,
            ["Hello there.", "How are you?", "Fine and you.", "Good."]
        );
    }

    /// The shell extension of 0.3.3+git924 reads every entry of `Captions` and
    /// draws a box for it: a setup with only Read aloud must not be in the
    /// feed it reads, though Settings still sees it in `CaptionStatus`.
    #[tokio::test(start_paused = true)]
    async fn the_feed_an_older_overlay_reads_has_no_box_for_a_read_aloud_only_setup() {
        let mut only_voice = reading_graph();
        only_voice.outputs.retain(|o| o.sink == Sink::Speak);
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![only_voice, reading_graph_named("other")],
        );
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Ready];
        settle().await;
        let board = rig.board.snapshot();
        // What the git924 extension does: every entry of the feed is a box.
        let old_extension_boxes = |json: &str| -> Vec<String> {
            let wire: serde_json::Value = serde_json::from_str(json).unwrap();
            wire["captions"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|c| c["id"].as_str().map(str::to_owned))
                .collect()
        };
        assert_eq!(old_extension_boxes(&overlay_json(&board)), ["other"]);
        assert_eq!(old_extension_boxes(&to_json(&board)), ["talk", "other"]);
    }

    /// What the daemon serves for the captions: `Captions` is what the
    /// overlays draw, `CaptionStatus` every setup for Settings.
    #[tokio::test]
    async fn the_board_is_served_on_the_bus_as_captions_and_as_caption_status() {
        if std::env::var("MYNA_DBUS_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set MYNA_DBUS_TESTS=1 (needs a session bus)");
            return;
        }
        let mut only_voice = reading_graph();
        only_voice.outputs.retain(|o| o.sink == Sink::Speak);
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![only_voice, reading_graph_named("other")],
        );
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Ready];
        let _owner = crate::dbus::serve::ZbusBus::serve_with(
            None,
            None,
            None,
            None,
            None,
            None,
            Some(rig.board.clone()),
        )
        .await
        .expect("serve owns the name: a session bus is promised by MYNA_DBUS_TESTS");
        let conn = zbus::Connection::session().await.expect("session bus");
        let properties = zbus::fdo::PropertiesProxy::builder(&conn)
            .destination(crate::dbus::BUS_NAME)
            .unwrap()
            .path(crate::dbus::OBJECT_PATH)
            .unwrap()
            .build()
            .await
            .expect("properties proxy");
        let interface = zbus::names::InterfaceName::try_from(crate::dbus::BUS_NAME).unwrap();
        let ids = |json: &str| -> Vec<String> {
            let wire: serde_json::Value = serde_json::from_str(json).unwrap();
            wire["captions"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|c| c["id"].as_str().map(str::to_owned))
                .collect()
        };
        let read = |name: &'static str| {
            let (properties, interface) = (properties.clone(), interface.clone());
            async move {
                let value = properties.get(interface, name).await.expect(name);
                String::try_from(value).unwrap()
            }
        };
        for _ in 0..200 {
            if !ids(&read("CaptionStatus").await).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ids(&read("CaptionStatus").await), ["talk", "other"]);
        assert_eq!(ids(&read("Captions").await), ["other"]);
    }

    /// Charles, 2026-12-13: with Captions on screen removed and only Read
    /// aloud left, the overlay still came up.
    #[tokio::test(start_paused = true)]
    async fn a_setup_without_captions_on_screen_asks_for_no_overlay() {
        let mut only_voice = reading_graph();
        only_voice.outputs.retain(|o| o.sink == Sink::Speak);
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![only_voice, reading_graph_named("other")],
        );
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Ready];
        settle().await;
        assert!(!status(&rig, "talk").unwrap().overlay);
        assert!(status(&rig, "other").unwrap().overlay);
    }

    #[test]
    fn what_is_read_is_in_the_language_the_steps_write() {
        let mut graph = reading_graph();
        assert_eq!(spoken_in(&graph, Some("en")).as_deref(), Some("en"));
        assert_eq!(spoken_in(&graph, None), None);
        graph.language = "fr".into();
        assert_eq!(spoken_in(&graph, None).as_deref(), Some("fr"));
        let mut step = myna_graphs::graphs::GraphStep::new("translate");
        step.params.insert("to".into(), "es".into());
        graph.steps.push(step);
        assert_eq!(spoken_in(&graph, Some("en")).as_deref(), Some("es"));
    }

    /// The voice stays busy: reading aloud stops and the caption says so,
    /// while the words go on.
    #[tokio::test(start_paused = true)]
    async fn a_voice_that_cannot_keep_up_is_said_beside_the_captions() {
        struct Busy(Heard);
        #[async_trait::async_trait]
        impl Speaker for Busy {
            async fn speak(
                &self,
                text: &str,
                language: Option<&str>,
                voice: Option<&str>,
            ) -> Result<(), myna_platform::speech::SpeakError> {
                self.0.speak(text, language, voice).await
            }
            fn backlog(&self) -> usize {
                1
            }
        }
        let rig = rig(vec![app(7, "Firefox")], vec![reading_graph()]);
        *rig.fake.speaker.lock().unwrap() = Some(Arc::new(Busy(Heard::default())));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::Final("One. Two. Three.".into()),
        ];
        settle().await;
        tokio::time::sleep(Duration::from_secs(35)).await;
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        settle().await;
        let caption = status(&rig, "talk").unwrap();
        assert!(
            caption.notice.contains("cannot keep up"),
            "{:?}",
            caption.notice
        );
        assert!(caption.text.contains("Three."), "captions go on");
    }

    #[tokio::test(start_paused = true)]
    async fn a_setup_without_read_aloud_speaks_nothing() {
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        let heard = Arc::new(Heard::default());
        let speaker = Arc::clone(&heard);
        *rig.fake.speaker.lock().unwrap() = Some(speaker);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::Final("Hello there. Bye.".into()),
        ];
        settle().await;
        settle().await;
        assert!(heard.said.lock().unwrap().is_empty());
    }

    fn words(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// What the model hears is what the overlay is sent and what lands in
    /// the file, whatever the events do: pieces that split words, several
    /// sentences in one piece, a closing transcript that goes on past them,
    /// a source that goes and comes back, a pause, a rotation mid-sentence.
    #[tokio::test(start_paused = true)]
    async fn the_file_holds_the_committed_text_the_overlay_was_sent() {
        let home = std::env::temp_dir().join(format!("myna-captions-same-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&home));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("meeting-notes.md"), "").unwrap();
        let rig = rig_saving(vec![app(7, "Firefox")], vec![saving_graph(&home)]);
        let saved = home.join("meeting-notes.md");
        let piece = |s: &str| OrchestratorEvent::Final(s.into());

        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Ready,
            piece("Calisthen"),
            piece("ics and found"),
            piece("ation. Progress dis"),
            piece("appeared , then"),
            OrchestratorEvent::Unstable(" it was".into()),
            OrchestratorEvent::Done(
                "Calisthenics and foundation. Progress disappeared , then it was gone.".into(),
            ),
        ];
        settle().await;
        rig.nodes.send(vec![]).unwrap();
        settle().await;

        *rig.fake.script.lock().unwrap() = vec![
            piece(" Second"),
            piece(" sentence. Third one. Fourth"),
            piece(" is open"),
        ];
        rig.nodes.send(vec![app(9, "Firefox")]).unwrap();
        settle().await;

        *rig.fake.quiet.lock().unwrap() = true;
        tokio::time::sleep(Duration::from_secs(5)).await;
        *rig.fake.quiet.lock().unwrap() = false;

        *rig.fake.script.lock().unwrap() = vec![piece(" and rot"), piece("ates here.")];
        tokio::time::sleep(Timing::default().rotate + Duration::from_secs(10)).await;

        let caption = status(&rig, "talk").unwrap();
        let heard = words(caption.text.get(..caption.stable).unwrap());
        rig.wanted.send(Vec::new()).unwrap();
        settle().await;
        let file = std::fs::read_to_string(&saved).unwrap();
        drop(std::fs::remove_dir_all(&home));
        // The box began again with the second playback; the file keeps both.
        let first = "Calisthenics and foundation. Progress disappeared , then it was gone.";
        assert_eq!(words(&file), format!("{first} {heard}"), "file:\n{file}");
        for line in file.lines() {
            let sentences = line
                .split(['.', '?', '!'])
                .filter(|s| !s.trim().is_empty())
                .count();
            assert!(sentences <= 1, "{line:?} holds two sentences");
        }
    }

    /// Words refused before the folder was open are gone: the line they
    /// left open is not a line the file has to end.
    #[tokio::test]
    async fn a_file_made_after_a_refusal_does_not_begin_with_a_line_break() {
        for steps in [false, true] {
            let home = std::env::temp_dir()
                .join(format!("myna-captions-late-{}-{steps}", std::process::id()));
            drop(std::fs::remove_dir_all(&home));
            std::fs::create_dir_all(&home).unwrap();
            let mut graph = saving_graph(&home);
            if steps {
                graph.steps = spanish().steps;
            }
            let rig = rig_saving(vec![app(7, "Firefox")], vec![graph]);
            *rig.fake.provider.lock().unwrap() = Some(translator(
                if steps { "late-es" } else { "late" },
                "es",
                Duration::ZERO,
            ));
            *rig.fake.script.lock().unwrap() =
                vec![OrchestratorEvent::Final("Hello there.".into())];
            *rig.fake.on_stop.lock().unwrap() =
                vec![OrchestratorEvent::Final(" How are you?".into())];
            rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
            until(&rig, "the first sentence", |c| c.text.contains("Hello")).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("meeting-notes.md"), "").unwrap();
            rig.nodes.send(vec![]).unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            rig.wanted.send(Vec::new()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            let saved = home.join("meeting-notes.md");
            let file = std::fs::read_to_string(&saved).unwrap();
            drop(std::fs::remove_dir_all(&home));
            assert!(
                !file.is_empty() && !file.starts_with('\n'),
                "steps {steps}: {file:?}"
            );
            assert!(file.contains("How are you?"), "steps {steps}: {file:?}");
        }
    }

    /// A file that cannot be saved is said beside the words, once its
    /// reason is known, and goes when saving works again.
    #[tokio::test]
    async fn a_refused_file_is_said_beside_the_words_until_it_saves_again() {
        let home = std::env::temp_dir().join(format!("myna-captions-said-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&home));
        std::fs::create_dir_all(&home).unwrap();
        let rig = rig_saving(vec![app(7, "Firefox")], vec![saving_graph(&home)]);
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("Hello there.".into())];
        *rig.fake.on_stop.lock().unwrap() = vec![OrchestratorEvent::Final(" Again.".into())];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "a refusal", |c| c.notice.contains("Not saved")).await;
        assert!(caption.text.contains("Hello"), "the words still show");
        assert!(caption.save.contains("Not saved"), "{caption:?}");
        assert_eq!(caption.message, "", "said once, not twice");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("meeting-notes.md"), "").unwrap();
        rig.nodes.send(vec![]).unwrap();
        let caption = until(&rig, "saving again", |c| c.save.is_empty()).await;
        assert_eq!(caption.notice, "");
        drop(std::fs::remove_dir_all(&home));
    }

    /// A provider that goes away mid-captions leaves the words as heard,
    /// and says why.
    #[tokio::test]
    async fn a_provider_that_goes_away_is_said_beside_the_words() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        let socket = translator("gone", "es", Duration::ZERO);
        *rig.fake.provider.lock().unwrap() = Some(socket.clone());
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("One.".into())];
        *rig.fake.on_stop.lock().unwrap() = vec![OrchestratorEvent::Final(" Two.".into())];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        until(&rig, "the first", |c| c.text.contains("[es] One.")).await;
        std::fs::remove_file(&socket).unwrap();
        rig.nodes.send(vec![]).unwrap();
        let caption = until(&rig, "a notice", |c| !c.notice.is_empty()).await;
        assert!(
            caption.notice.contains("not answering"),
            "{}",
            caption.notice
        );
        assert!(caption.text.contains("Two."), "{}", caption.text);
    }

    /// Words already on disk stay as they were heard; what the closing
    /// transcript adds after them is written whatever it recased.
    #[tokio::test(start_paused = true)]
    async fn a_closing_transcript_does_not_rewrite_but_adds_what_follows() {
        let home = std::env::temp_dir().join(format!("myna-captions-close-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&home));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("meeting-notes.md"), "").unwrap();
        let rig = rig_saving(vec![app(7, "Firefox")], vec![saving_graph(&home)]);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Final("hello ther".into()),
            OrchestratorEvent::Final("e. how are you".into()),
            OrchestratorEvent::Done("Hello there. How are you? Fine, thanks.".into()),
        ];
        settle().await;
        assert_eq!(
            status(&rig, "talk").unwrap().text,
            "Hello there. How are you? Fine, thanks."
        );
        rig.wanted.send(Vec::new()).unwrap();
        settle().await;
        let saved = home.join("meeting-notes.md");
        assert_eq!(
            std::fs::read_to_string(&saved).unwrap(),
            "hello there.\nhow are you?\nFine, thanks.\n"
        );
        drop(std::fs::remove_dir_all(&home));
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_is_rotated_and_the_transcript_carries_on() {
        let rig = rig(
            vec![app(7, "Firefox")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("One.".into())];
        tokio::time::sleep(Timing::default().rotate + Duration::from_secs(5)).await;
        assert_eq!(rig.fake.started.lock().unwrap().len(), 2);
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 1);
        assert_eq!(status(&rig, "talk").unwrap().text, "One. One.");
    }

    #[tokio::test(start_paused = true)]
    async fn an_edited_graph_restarts_on_its_new_source() {
        let rig = rig(
            vec![app(7, "Firefox"), app(8, "Spotify")],
            vec![captions(
                "talk",
                Source::App {
                    name: "Firefox".into(),
                },
            )],
        );
        settle().await;
        rig.wanted
            .send(vec![captions(
                "talk",
                Source::App {
                    name: "Spotify".into(),
                },
            )])
            .unwrap();
        settle().await;
        let started = rig.fake.started.lock().unwrap().clone();
        assert_eq!(started.last().unwrap().1, Target::app("Spotify"));
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 1);
    }

    /// A text provider that translates English to `to` by writing "[to] "
    /// before each sentence, taking `delay` over it.
    fn translator(name: &str, to: &'static str, delay: Duration) -> std::path::PathBuf {
        translator_from(name, "en", to, delay)
    }

    /// `translator`, for text in `from`.
    fn translator_from(
        name: &str,
        from: &'static str,
        to: &'static str,
        delay: Duration,
    ) -> std::path::PathBuf {
        translator_installing(name, from, to, delay, None, Duration::ZERO)
    }

    /// `translator_from`, a model that is not installed when `install`
    /// names the component it needs, and takes `warm` to load.
    fn translator_installing(
        name: &str,
        from: &'static str,
        to: &'static str,
        delay: Duration,
        install: Option<&'static str>,
        warm: Duration,
    ) -> std::path::PathBuf {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let dir =
            std::env::temp_dir().join(format!("myna-captions-tr-{}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut line = String::new();
                    BufReader::new(read).read_line(&mut line).await.unwrap();
                    let call: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let reply = match call["op"].as_str() {
                        Some("capabilities") => serde_json::json!({
                            "protocol": "myna-text-v1",
                            "models": [{"id": "tr", "task": "text.translate", "class": "translate",
                                "covers": {"language": [from], "to": [to]},
                                "install": install}]
                        }),
                        Some("warm") => {
                            tokio::time::sleep(warm).await;
                            serde_json::json!({ "text": "" })
                        }
                        Some("run") => {
                            tokio::time::sleep(delay).await;
                            let text = call["text"].as_str().unwrap_or_default();
                            serde_json::json!({ "text": format!("[{to}] {text}") })
                        }
                        _ => serde_json::json!({ "text": "" }),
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

    /// Charles' setup: Firefox, Parakeet, one step that translates to Spanish.
    fn spanish() -> Graph {
        let mut graph = captions(
            "talk",
            Source::App {
                name: "Firefox".into(),
            },
        );
        graph.model.snap = Some("myna-parakeet".into());
        graph.steps = vec![myna_graphs::graphs::GraphStep::new("text.translate").with("to", "es")];
        graph
    }

    async fn until(rig: &Rig, what: &str, done: impl Fn(&Caption) -> bool) -> Caption {
        for _ in 0..300 {
            if let Some(caption) = status(rig, "talk").filter(&done) {
                return caption;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never: {what}: {:?}", status(rig, "talk"));
    }

    /// The red test: the steps were never run, so Spanish never showed.
    #[tokio::test]
    async fn a_finished_sentence_shows_as_its_steps_leave_it_and_the_rest_as_heard() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() = Some(translator("es", "es", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Final("Hello everyone.".into()),
            OrchestratorEvent::Final(" And welcome".into()),
            OrchestratorEvent::Unstable("to the show".into()),
            OrchestratorEvent::Unstable("to the show".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "spanish", |c| {
            c.text == "[es] Hello everyone. [es] And welcome to the show"
        })
        .await;
        assert_eq!(
            caption.text,
            "[es] Hello everyone. [es] And welcome to the show"
        );
        assert_eq!(
            caption.text.get(..caption.stable),
            Some("[es] Hello everyone.")
        );
    }

    /// What the file holds is what the overlay settled on, processed.
    #[tokio::test]
    async fn the_file_holds_the_processed_text_the_overlay_settled_on() {
        let home = std::env::temp_dir().join(format!("myna-captions-steps-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&home));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("meeting-notes.md"), "").unwrap();
        let mut graph = saving_graph(&home);
        graph.steps = spanish().steps;
        let rig = rig_saving(vec![app(7, "Firefox")], vec![graph]);
        *rig.fake.provider.lock().unwrap() = Some(translator("file", "es", Duration::ZERO));
        let piece = |s: &str| OrchestratorEvent::Final(s.into());
        *rig.fake.script.lock().unwrap() = vec![
            piece("One sentence. Two sen"),
            piece("tences. Three"),
            OrchestratorEvent::Done("One sentence. Two sentences. Three things.".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "all three", |c| {
            c.text.matches("[es]").count() == 3 && c.stable == c.text.len()
        })
        .await;
        let heard = words(caption.text.get(..caption.stable).unwrap());
        assert_eq!(
            heard,
            "[es] One sentence. [es] Two sentences. [es] Three things."
        );
        rig.wanted.send(Vec::new()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let saved = home.join("meeting-notes.md");
        let file = std::fs::read_to_string(&saved).unwrap();
        drop(std::fs::remove_dir_all(&home));
        assert_eq!(words(&file), heard, "file:\n{file}");
        assert_eq!(file.lines().count(), 3, "a line a sentence: {file}");
    }

    /// A step with no model for its pair says so and the words go on as heard.
    #[tokio::test]
    async fn a_step_that_cannot_run_says_so_and_the_original_words_go_on_showing() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() = Some(translator("fr", "fr", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![OrchestratorEvent::Final("Hello everyone.".into())];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "a notice", |c| c.stable > 0 && !c.notice.is_empty()).await;
        assert_eq!(caption.text, "Hello everyone.");
        assert!(caption.notice.contains("cannot run"), "{}", caption.notice);
    }

    /// A slow step never holds up the words that follow: they show as heard
    /// at once, and settle in order as the steps get to them.
    #[tokio::test]
    async fn a_slow_step_never_blocks_the_next_words() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() =
            Some(translator("slow", "es", Duration::from_millis(400)));
        let piece = |s: &str| OrchestratorEvent::Final(s.into());
        *rig.fake.script.lock().unwrap() = vec![
            piece("A one."),
            piece(" B two."),
            piece(" C three."),
            piece(" D four."),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let early = until(&rig, "all four as heard", |c| c.text.contains("D four.")).await;
        assert!(early.stable < early.text.len(), "{early:?}");
        let late = until(&rig, "all four translated", |c| {
            c.text.matches("[es]").count() == 4
        })
        .await;
        assert_eq!(
            late.text,
            "[es] A one. [es] B two. [es] C three. [es] D four."
        );
    }

    /// The installed myna-translation provider, not a stand-in: set
    /// `MYNA_TEXT_SOCKET` to its socket and run with --ignored.
    #[tokio::test]
    #[ignore = "needs the real myna-translation provider"]
    async fn the_real_translation_provider_turns_a_sentence_into_spanish() {
        let socket = std::env::var("MYNA_TEXT_SOCKET").expect("MYNA_TEXT_SOCKET");
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() = Some(socket.into());
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Final("Good morning, how are you today?".into()),
            OrchestratorEvent::Final(" We will start the meeting now.".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "both sentences settled", |c| {
            c.stable > 0 && c.stable == c.text.len()
        })
        .await;
        println!("{}", caption.text);
        assert!(
            caption.text.contains("Buenos") || caption.text.contains("Buen"),
            "{}",
            caption.text
        );
        assert!(!caption.text.contains("morning"), "{}", caption.text);
    }

    /// The journey of continuous speech: the model commits every 16 to 20 s
    /// and shows its drafts between. The draft shows in the target language
    /// from the first words, dimmed, and never as heard.
    #[tokio::test]
    async fn the_draft_shows_in_the_target_language_before_any_commit() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() = Some(translator("draft", "es", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Unstable("He would".into()),
            OrchestratorEvent::Unstable("He would see them".into()),
            OrchestratorEvent::Unstable("He would see them".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "a spanish draft", |c| {
            c.text == "[es] He would see them"
        })
        .await;
        assert_eq!(caption.stable, 0, "still a draft, so dimmed");
    }

    /// The journey that froze: the model flips one early word ("Carey" and
    /// "Carrie") in every hypothesis while the speaker goes on. The flip
    /// holds nothing back: the clauses that have ended are translated at once
    /// and the words after them a moment later.
    #[tokio::test]
    async fn one_word_the_model_keeps_flipping_does_not_hold_back_what_follows() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() = Some(translator("flip", "es", Duration::ZERO));
        let said = |t: &str| OrchestratorEvent::Unstable(t.into());
        *rig.fake.script.lock().unwrap() = vec![
            said("He could arrange that satisfactorily, for Carey"),
            said(
                "He could arrange that satisfactorily, for Carrie would be glad to wait. His first",
            ),
            said(
                "He could arrange that satisfactorily, for Carey would be glad to wait. His first impulse was to write four words.",
            ),
            said(
                "He could arrange that satisfactorily, for Carrie would be glad to wait. His first impulse was to write four words. He began to wish that",
            ),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let clauses = "[es] He could arrange that satisfactorily, [es] for Carrie would be glad to wait. [es] His first impulse was to write four words.";
        let started = std::time::Instant::now();
        until(&rig, "the finished clauses", |c| {
            c.text.starts_with(clauses)
        })
        .await;
        assert!(
            started.elapsed() < Duration::from_millis(900),
            "{:?}",
            started.elapsed()
        );
        let all = until(&rig, "the words after them", |c| {
            c.text.ends_with("[es] He began to wish that")
        })
        .await;
        assert!(
            started.elapsed() < Duration::from_millis(2500),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(all.stable, 0, "all still a draft");
    }

    fn to_english() -> Graph {
        let mut graph = spanish();
        graph.steps = vec![myna_graphs::graphs::GraphStep::new("text.translate").with("to", "en")];
        graph
    }

    /// Charles' third complaint: the speech model hears Japanese (as it did
    /// Chinese) and the steps went on reading the setting's English, so
    /// nothing was translated. They run on what it reports.
    #[tokio::test]
    async fn the_steps_run_on_the_language_the_model_reports() {
        let rig = rig(vec![app(7, "Firefox")], vec![to_english()]);
        *rig.fake.provider.lock().unwrap() =
            Some(translator_from("heard", "ja", "en", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Language("ja".into()),
            OrchestratorEvent::Final("\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}\u{3002}".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "english", |c| {
            c.text == "[en] \u{3053}\u{3093}\u{306b}\u{3061}\u{306f}\u{3002}"
        })
        .await;
        assert_eq!(caption.notice, "");
    }

    /// Captions of a Chinese clip into English, the model still loading:
    /// the draft heard meanwhile shows as heard, then in English once the
    /// model is ready, though the speech model says nothing new.
    #[tokio::test]
    async fn a_draft_heard_while_the_model_loads_is_translated_once_it_has() {
        let rig = rig(vec![app(7, "Firefox")], vec![to_english()]);
        *rig.fake.provider.lock().unwrap() = Some(translator_installing(
            "cold",
            "zh",
            "en",
            Duration::ZERO,
            None,
            Duration::from_millis(1500),
        ));
        // The language is heard once the providers have answered, as on a
        // real clip, so its model is the one loading.
        *rig.fake.pace.lock().unwrap() = Duration::from_millis(300);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Unstable("\u{4f60}\u{597d}".into()),
            OrchestratorEvent::Language("zh".into()),
            OrchestratorEvent::Unstable("\u{4f60}\u{597d}\u{4e16}\u{754c}".into()),
            OrchestratorEvent::Unstable("\u{4f60}\u{597d}\u{4e16}\u{754c}".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        until(&rig, "heard", |c| {
            c.text == "\u{4f60}\u{597d}\u{4e16}\u{754c}"
        })
        .await;
        until(&rig, "english", |c| {
            c.text == "[en] \u{4f60}\u{597d}\u{4e16}\u{754c}"
        })
        .await;
    }

    /// A draft already in the language the step translates to has nothing
    /// to translate and says nothing about it.
    #[tokio::test]
    async fn a_draft_already_in_the_target_language_raises_no_notice() {
        let rig = rig(vec![app(7, "Firefox")], vec![to_english()]);
        *rig.fake.provider.lock().unwrap() =
            Some(translator_from("same", "ja", "en", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Language("en".into()),
            OrchestratorEvent::Unstable("Okay".into()),
            OrchestratorEvent::Unstable("Okay then".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "draft", |c| c.text == "Okay then").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let caption = status(&rig, "talk").unwrap_or(caption);
        assert_eq!(caption.notice, "");
    }

    /// Charles' second complaint: a pair that is not installed passed the
    /// words through with nothing said. The notice names what to install.
    #[tokio::test]
    async fn a_pair_that_is_not_installed_says_the_component_to_install() {
        let rig = rig(vec![app(7, "Firefox")], vec![to_english()]);
        *rig.fake.provider.lock().unwrap() = Some(translator_installing(
            "missing",
            "ja",
            "en",
            Duration::ZERO,
            Some("model-translate-ja-en"),
            Duration::ZERO,
        ));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Language("ja".into()),
            OrchestratorEvent::Final("\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}\u{3002}".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "notice", |c| {
            c.notice.contains("model-translate-ja-en")
        })
        .await;
        assert!(
            caption.text.contains("\u{3053}\u{3093}"),
            "{}",
            caption.text
        );
    }

    /// How often the box text changes while the model rewords its draft
    /// ten times a second, in Japanese, with or without the step.
    async fn box_changes(steps: bool) -> usize {
        let mut graph = to_english();
        if !steps {
            graph.steps.clear();
        }
        let rig = rig(vec![app(7, "Firefox")], vec![graph]);
        *rig.fake.provider.lock().unwrap() = Some(translator_from(
            if steps { "flicker" } else { "plain" },
            "ja",
            "en",
            Duration::ZERO,
        ));
        *rig.fake.pace.lock().unwrap() = Duration::from_millis(100);
        let mut script = vec![OrchestratorEvent::Language("ja".into())];
        for i in 0..30 {
            let head = ["\u{79c1}", "\u{50d5}", "\u{4ffa}"][i % 3];
            script.push(OrchestratorEvent::Unstable(format!(
                "{head}\u{4eca}\u{65e5}\u{306f}\u{5929}\u{6c17}\u{304c}\u{3044}\u{3044}{}",
                "\u{3067}\u{3059}".repeat(i / 4)
            )));
        }
        *rig.fake.script.lock().unwrap() = script;
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let mut last = String::new();
        let mut changes = 0;
        for _ in 0..360 {
            if let Some(caption) = status(&rig, "talk") {
                if caption.text != last && !caption.text.is_empty() {
                    changes += usize::from(!last.is_empty());
                    last = caption.text;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        changes
    }

    /// Charles' fourth complaint: with a Translate step the overlay
    /// flickered like crazy, without it not. The step must not change the
    /// box more often than the words do.
    #[tokio::test]
    async fn a_translate_step_does_not_make_the_box_change_faster_than_the_words() {
        let without = box_changes(false).await;
        let with = box_changes(true).await;
        eprintln!("box changes in 3.6 s: without {without}, with {with}");
        assert!(
            with <= 8,
            "with the step: {with} changes (without: {without})"
        );
        assert!(with <= without, "with {with}, without {without}");
    }

    /// A step that cannot run leaves the draft as heard, with the notice.
    #[tokio::test]
    async fn the_draft_stays_as_heard_when_the_step_cannot_run() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() = Some(translator("nodraft", "fr", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Unstable("He would see".into()),
            OrchestratorEvent::Unstable("He would see".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "notice", |c| !c.notice.is_empty()).await;
        assert_eq!(caption.text, "He would see");
    }

    /// A step too slow to keep up with drafts is not asked for them, and
    /// they never queue behind it.
    #[tokio::test]
    async fn a_step_too_slow_for_drafts_is_skipped_for_them() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() =
            Some(translator("slowdraft", "es", Duration::from_millis(600)));
        *rig.fake.pace.lock().unwrap() = Duration::from_millis(650);
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Unstable("One".into()),
            OrchestratorEvent::Unstable("One two".into()),
            OrchestratorEvent::Unstable("One two three".into()),
            OrchestratorEvent::Unstable("One two three".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        let caption = until(&rig, "heard", |c| c.text == "One two three").await;
        assert_eq!(caption.stable, 0);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(status(&rig, "talk").unwrap().text, "One two three");
    }

    /// The journey of short clips: the source goes before the model commits.
    /// The session is ended and drained, so the end of the last sentence is
    /// finished, translated, shown as settled and saved.
    #[tokio::test]
    async fn a_source_that_goes_before_a_commit_has_its_last_words_finished() {
        let home = std::env::temp_dir().join(format!("myna-captions-drain-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&home));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("meeting-notes.md"), "").unwrap();
        let mut graph = saving_graph(&home);
        graph.steps = spanish().steps;
        let rig = rig_saving(vec![app(7, "Firefox")], vec![graph]);
        *rig.fake.provider.lock().unwrap() = Some(translator("drain", "es", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Unstable("They were".into()),
            OrchestratorEvent::Unstable("They were".into()),
        ];
        *rig.fake.on_stop.lock().unwrap() =
            vec![OrchestratorEvent::Done("They were walking home.".into())];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        until(&rig, "the draft", |c| c.text == "[es] They were").await;
        rig.nodes.send(vec![]).unwrap();
        let caption = until(&rig, "finished", |c| {
            c.text == "[es] They were walking home." && c.stable == c.text.len()
        })
        .await;
        assert!(!caption.playing, "nothing plays any more");
        rig.wanted.send(Vec::new()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let saved = home.join("meeting-notes.md");
        let file = std::fs::read_to_string(&saved).unwrap();
        drop(std::fs::remove_dir_all(&home));
        assert_eq!(words(&file), "[es] They were walking home.", "{file}");
    }

    /// A backend that says nothing as it stops: the draft is what was said.
    #[tokio::test]
    async fn a_draft_the_backend_never_closes_is_kept_when_the_source_goes() {
        let rig = rig(vec![app(7, "Firefox")], vec![spanish()]);
        *rig.fake.provider.lock().unwrap() = Some(translator("keep", "es", Duration::ZERO));
        *rig.fake.script.lock().unwrap() = vec![
            OrchestratorEvent::Unstable("They were".into()),
            OrchestratorEvent::Unstable("They were".into()),
        ];
        rig.nodes.send(vec![app(7, "Firefox")]).unwrap();
        until(&rig, "the draft", |c| c.text == "[es] They were").await;
        rig.nodes.send(vec![]).unwrap();
        until(&rig, "kept", |c| {
            c.text == "[es] They were" && c.stable == c.text.len()
        })
        .await;
    }

    #[test]
    fn the_board_target_is_present_by_serial_or_by_microphone_name() {
        let nodes = [
            node(7, NodeKind::Mic, "alsa_input.usb", "USB"),
            node(8, NodeKind::App, "Firefox", "Firefox"),
        ];
        assert!(present(&nodes, &Target::serial(8)));
        assert!(!present(&nodes, &Target::serial(9)));
        assert!(present(&nodes, &Target::name("alsa_input.usb")));
        assert!(!present(&nodes, &Target::name("alsa_input.other")));
        assert!(
            !present(&nodes, &Target::name("Firefox")),
            "a name is a microphone's, not an app's"
        );
        assert!(
            !present(&nodes, &Target::name("8")),
            "a name is not a serial"
        );
    }

    #[test]
    fn the_board_target_runs_only_while_its_own_node_does() {
        let mut idle_mic = node(7, NodeKind::Mic, "alsa_input.usb", "USB");
        idle_mic.running = false;
        let nodes = [idle_mic, app(8, "Firefox")];
        assert!(running(&nodes, &Target::serial(8)));
        assert!(!running(&nodes, &Target::serial(7)), "present but idle");
        assert!(!running(&nodes, &Target::serial(9)));
        assert!(!running(&nodes, &Target::name("alsa_input.usb")));
        assert!(!running(&nodes, &Target::name("Firefox")));
        let mut live_mic = nodes[0].clone();
        live_mic.running = true;
        assert!(running(&[live_mic], &Target::name("alsa_input.usb")));
    }

    #[test]
    fn the_board_publishes_only_what_changed() {
        let board = Board::default();
        let mut seen = board.subscribe();
        let caption = |text: &str| Caption {
            id: "talk".into(),
            name: "Talk".into(),
            status: Status::Listening,
            message: String::new(),
            source: String::new(),
            stream: String::new(),
            text: text.into(),
            stable: 0,
            notice: String::new(),
            save: String::new(),
            playing: false,
            turns: Vec::new(),
            overlay: true,
        };
        board.put(caption("a"));
        assert!(seen.has_changed().unwrap(), "a new caption");
        seen.mark_unchanged();
        board.put(caption("a"));
        assert!(!seen.has_changed().unwrap(), "the same caption again");
        board.put(caption("b"));
        assert!(seen.has_changed().unwrap());
        assert_eq!(board.snapshot()[0].text, "b");
        seen.mark_unchanged();
        board.remove("other");
        assert!(!seen.has_changed().unwrap(), "nothing of that id to remove");
        board.remove("talk");
        assert!(seen.has_changed().unwrap());
        assert_eq!(board.snapshot(), <[Caption; 0]>::default());
    }

    #[test]
    fn the_property_is_json_a_window_can_read() {
        let json = to_json(&[Caption {
            id: "talk".into(),
            name: "Talk".into(),
            status: Status::Waiting,
            message: "Gone".into(),
            source: "Firefox".into(),
            stream: "Old tab".into(),
            text: "Hi".into(),
            stable: 2,
            notice: String::new(),
            save: String::new(),
            playing: false,
            turns: Vec::new(),
            overlay: true,
        }]);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap(),
            serde_json::json!({"captions":[{"id":"talk","name":"Talk","status":"waiting",
                "message":"Gone","source":"Firefox","stream":"Old tab","text":"Hi","stable":2,"playing":false,"overlay":true}]})
        );

        let with_turns = to_json(&[Caption {
            id: "talk".into(),
            name: "Talk".into(),
            status: Status::Listening,
            message: String::new(),
            source: "Firefox".into(),
            stream: String::new(),
            text: "Hello there. Hi".into(),
            stable: 12,
            notice: String::new(),
            save: String::new(),
            playing: true,
            turns: vec![CaptionSpeakerTurn {
                speaker: 1,
                start: 0,
                end: 12,
            }],
            overlay: true,
        }]);
        let parsed: serde_json::Value = serde_json::from_str(&with_turns).unwrap();
        assert_eq!(parsed["captions"][0]["turns"][0]["speaker"], 1);
        assert_eq!(parsed["captions"][0]["turns"][0]["end"], 12);
    }
}
