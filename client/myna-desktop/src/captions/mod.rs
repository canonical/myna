//! Live captions: a captions graph that is switched on listens to its source
//! for as long as it is on and publishes what it hears as a running
//! transcript, which a caption window shows.
//!
//! Beside dictation, never through it: a caption graph gets its own backend
//! sessions (see [`CaptionSessions`]) and its own capture, so the controller,
//! the indicator and the cues are untouched. Only applications run; a
//! microphone source says why it does not. A source that goes away (a tab
//! closed) is waited for and followed to its next node.

mod follow;
mod labels;
pub mod past;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use follow::follow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gettextrs::gettext;
use myna_audio::{AudioNode, NodeKind, Target, TargetKind};
use myna_core::diarization::{CaptionSpeakerTurn, SpeakerTurn};
use myna_graphs::graphs::{Graph, Graphs, Kind, Source};
use myna_orchestrator::OrchestratorEvent;
use myna_platform::speech::Speaker;
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use self::past::Past;
use crate::controller::Session;
use crate::live::Live;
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
    /// What to ask `CaptionsPast` for to get the words before `text`; 0 when
    /// there are none.
    #[serde(skip_serializing_if = "nothing")]
    pub past: u64,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn nothing(past: &u64) -> bool {
    *past == 0
}

/// What the captions are, published as the `Captions` property.
#[derive(Debug, Clone)]
pub struct Board {
    captions: Arc<watch::Sender<Vec<Caption>>>,
    /// What each setup said before the words its caption shows.
    past: Arc<Mutex<HashMap<String, Past>>>,
    /// The most characters of it kept for each.
    scrollback: Live<usize>,
}

impl Default for Board {
    fn default() -> Self {
        Self::keeping(Live::new(myna_settings::captions_scrollback::DEFAULT))
    }
}

impl Board {
    /// A board that keeps as much of the past as `scrollback` says now.
    pub fn keeping(scrollback: Live<usize>) -> Self {
        Self {
            captions: Arc::default(),
            past: Arc::default(),
            scrollback,
        }
    }

    /// How much of the past is kept, to change it.
    pub fn scrollback(&self) -> Live<usize> {
        self.scrollback.clone()
    }

    /// A page of what the setup `id` said before, as JSON: the one that ends
    /// at `before`.
    pub fn past_json(&self, id: &str, before: u64) -> String {
        let past = self.past.lock().unwrap_or_else(PoisonError::into_inner);
        let page = past.get(id).map(|past| past.page(before));
        serde_json::json!(page.unwrap_or_default()).to_string()
    }

    pub fn subscribe(&self) -> watch::Receiver<Vec<Caption>> {
        self.captions.subscribe()
    }

    pub fn snapshot(&self) -> Vec<Caption> {
        self.captions.borrow().clone()
    }

    /// Show `caption`; `left` is the text that left the start of its words
    /// since the last time.
    fn put(&self, mut caption: Caption, left: &str) {
        self.captions.send_if_modified(|all| {
            let mut past = self.past.lock().unwrap_or_else(PoisonError::into_inner);
            let past = past.entry(caption.id.clone()).or_default();
            if !left.is_empty() {
                let turns = all
                    .iter()
                    .find(|c| c.id == caption.id && c.text.starts_with(left))
                    .map_or(&[][..], |c| &c.turns);
                past.push(left, turns, self.scrollback.get());
            }
            caption.past = past.end();
            match all.iter_mut().find(|c| c.id == caption.id) {
                Some(slot) if *slot == caption => return false,
                Some(slot) => *slot = caption,
                None => all.push(caption),
            }
            true
        });
    }

    fn remove(&self, id: &str) {
        self.past
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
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

/// Whether a session heard for `a` serves `b` as it is: they differ only in
/// their name, their voice and where the words go.
fn heard_alike(a: &Graph, b: &Graph) -> bool {
    let has_own_steps = |g: &Graph| g.outputs.iter().any(|o| !o.steps.is_empty());
    let with_outputs_of_b = Graph {
        name: b.name.clone(),
        outputs: b.outputs.clone(),
        voice: b.voice.clone(),
        ..a.clone()
    };
    // What cannot be listened to only ever says why.
    with_outputs_of_b == *b
        && !has_own_steps(a)
        && !has_own_steps(b)
        && refusal(&b.source).is_none()
}

/// A setup being followed, and the way to tell its task of an edit.
struct Running {
    graph: watch::Sender<Graph>,
    _task: Task,
}

/// A running task that stops with its owner.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run the captions graphs `wanted` names for as long as they stay named:
/// one task each, started when one appears, told when only its outputs
/// change, replaced when anything else does and stopped when it goes. Nothing runs while nothing is wanted.
pub async fn serve(
    mut wanted: watch::Receiver<Vec<Graph>>,
    nodes: watch::Receiver<Vec<AudioNode>>,
    sessions: Arc<dyn CaptionSessions>,
    board: Board,
    timing: Timing,
) {
    let mut running: HashMap<String, Running> = HashMap::new();
    loop {
        let want = wanted.borrow_and_update().clone();
        running.retain(|id, running| {
            let edited = want.iter().find(|g| g.id == *id);
            let keep = edited.is_some_and(|edited| {
                let same = heard_alike(&running.graph.borrow(), edited);
                if same {
                    running.graph.send_if_modified(|graph| {
                        let changed = graph != edited;
                        graph.clone_from(edited);
                        changed
                    });
                }
                same
            });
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
            let id = graph.id.clone();
            let (graph, edits) = watch::channel(graph);
            let task = Task(tokio::spawn(follow(
                edits,
                nodes.clone(),
                Arc::clone(&sessions),
                board.clone(),
                timing,
            )));
            running.insert(id, Running { graph, _task: task });
        }
        if wanted.changed().await.is_err() {
            break;
        }
    }
}
