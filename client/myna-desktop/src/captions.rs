//! Live captions: a captions graph that is switched on listens to its source
//! for as long as it is on and publishes what it hears as a running
//! transcript, which a caption window shows.
//!
//! Beside dictation, never through it: a caption graph gets its own backend
//! sessions (see [`CaptionSessions`]) and its own capture, so the controller,
//! the indicator and the cues are untouched. Only applications and output
//! devices run; a microphone source says why it does not. A source that goes
//! away (a tab closed, a device unplugged) is waited for and followed to its
//! next node.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gettextrs::gettext;
use myna_audio::{resolve, AudioNode, NodeKind, Resolved, Target, TargetKind};
use myna_core::graphs::{Graph, Graphs, Kind, Source};
use myna_core::transcript::{Revisions, Transcript};
use myna_orchestrator::{BackendError, OrchestratorEvent, SessionOutcome};
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::controller::Session;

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
    /// The transcript so far; text from `stable` on is still a guess.
    pub text: String,
    pub stable: usize,
}

/// What the captions are, published as the `Captions` property.
#[derive(Clone, Default)]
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

/// The captions as the property carries them.
pub fn to_json(captions: &[Caption]) -> String {
    serde_json::json!({ "captions": captions }).to_string()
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
        Source::App { .. } | Source::Output { .. } => None,
    }
}

fn describe(source: &Source) -> String {
    match source {
        Source::App { name } => name.clone(),
        Source::Output { sink } => sink.clone(),
        Source::Mic { node } => node.clone(),
        Source::DefaultMic | Source::File => String::new(),
    }
}

/// Whether the node `target` names is still in the graph.
fn present(nodes: &[AudioNode], target: &Target) -> bool {
    nodes.iter().any(|n| match target.kind {
        TargetKind::Serial => n.serial.to_string() == target.value,
        TargetKind::Name => n.kind == NodeKind::Mic && n.name == target.value,
        TargetKind::SinkMonitor => n.kind == NodeKind::Sink && n.name == target.value,
    })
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
                sessions.clone(),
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
    /// Rotated or ended by the backend.
    Finished,
    Failed(String),
}

/// Everything one graph's task keeps.
struct Follow {
    graph: Graph,
    nodes: watch::Receiver<Vec<AudioNode>>,
    sessions: Arc<dyn CaptionSessions>,
    board: Board,
    timing: Timing,
    transcript: Transcript,
    items: u32,
}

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
    };
    if let Some(why) = refusal(&run.graph.source) {
        run.show(Status::Unavailable, why);
        std::future::pending::<()>().await;
    }
    loop {
        let snapshot = run.nodes.borrow_and_update().clone();
        let target = match resolve(&snapshot, &run.graph.source) {
            Resolved::Node(target) => target,
            Resolved::Default | Resolved::Gone => {
                let what = describe(&run.graph.source);
                run.show(
                    Status::Waiting,
                    gettext("{source} is not playing or not connected.").replace("{source}", &what),
                );
                if run.nodes.changed().await.is_err() {
                    return;
                }
                continue;
            }
        };
        match run.session(target).await {
            End::SourceGone => {}
            End::Finished => tokio::time::sleep(run.timing.gap).await,
            End::Failed(message) => {
                run.show(Status::Failed, message);
                tokio::time::sleep(run.timing.retry).await;
            }
        }
    }
}

impl Follow {
    fn show(&self, status: Status, message: String) {
        let (text, stable) = self.transcript.display(Revisions::Draft);
        self.board.put(Caption {
            id: self.graph.id.clone(),
            name: self.graph.name.clone(),
            status,
            message,
            text,
            stable,
        });
    }

    /// One backend session on `target`, until it ends or its source goes.
    async fn session(&mut self, target: Target) -> End {
        self.items += 1;
        let item = self.items.to_string();
        let (events, mut heard) = mpsc::channel::<OrchestratorEvent>(64);
        let Session { run, stop, .. } = self.sessions.start(&self.graph, target.clone(), events);
        tokio::pin!(run);
        self.show(Status::Starting, String::new());
        let rotate = tokio::time::sleep(self.timing.rotate);
        tokio::pin!(rotate);
        let drain = tokio::time::sleep(Duration::MAX);
        tokio::pin!(drain);
        let (mut rotating, mut open, mut failure) = (false, true, None::<String>);
        let mut done = None;
        loop {
            tokio::select! {
                event = heard.recv(), if open => match event {
                    Some(event) => {
                        if let Some(f) = self.fold(&item, event) {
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
                changed = self.nodes.changed() => {
                    if changed.is_err() {
                        return End::SourceGone;
                    }
                    if !present(&self.nodes.borrow_and_update(), &target) {
                        myna_core::info_log!("captions", "{}: source gone", self.graph.id);
                        let what = describe(&self.graph.source);
                        self.show(
                            Status::Waiting,
                            gettext("{source} is not playing or not connected.")
                                .replace("{source}", &what),
                        );
                        return End::SourceGone;
                    }
                }
            }
            if done.is_some() && !open {
                break;
            }
        }
        match (failure, done) {
            (Some(message), _) => End::Failed(message),
            (None, Some(Err(e))) => End::Failed(failed(&e)),
            (None, Some(Ok(SessionOutcome::Failed { failure, .. }))) => {
                End::Failed(failure.headline)
            }
            _ => End::Finished,
        }
    }

    /// Fold one session event into the transcript and show it; a failure's
    /// headline when the event is one.
    fn fold(&mut self, item: &str, event: OrchestratorEvent) -> Option<String> {
        let status = match event {
            OrchestratorEvent::Loading => Status::Starting,
            OrchestratorEvent::Final(piece) => {
                self.transcript.delta(item, &piece, false);
                Status::Listening
            }
            OrchestratorEvent::Unstable(text) => {
                self.transcript.delta(item, &text, true);
                Status::Listening
            }
            OrchestratorEvent::Done(text) => {
                self.transcript.completed(item, &text);
                Status::Listening
            }
            OrchestratorEvent::Error { failure, .. } => return Some(failure.headline),
            OrchestratorEvent::Ready | OrchestratorEvent::Transcribing => Status::Listening,
            _ => return None,
        };
        self.show(status, String::new());
        None
    }
}

/// What a session that never ran says.
fn failed(e: &BackendError) -> String {
    match e {
        BackendError::Resolve(myna_orchestrator::backend::share::ResolveError::Absent(model)) => {
            gettext("This setup needs {model}, which is not connected.").replace("{model}", model)
        }
        e => e.headline(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::graphs::Output;
    use myna_core::StopHandle;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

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
                sink: myna_core::graphs::Sink::Captions,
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
    }

    struct Alive(Arc<AtomicUsize>);
    impl Drop for Alive {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl CaptionSessions for Fake {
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
            self.live.fetch_add(1, Ordering::SeqCst);
            let alive = Alive(self.live.clone());
            let script = self.script.lock().unwrap().clone();
            let watch = stop.clone();
            let run: crate::controller::SessionRun = Box::pin(async move {
                let _alive = alive;
                for event in script {
                    events.send(event).await.unwrap();
                }
                while !watch.is_stopped() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Ok(SessionOutcome::Completed {
                    transcript: String::new(),
                })
            });
            (run, stop).into()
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
        let fake = Arc::new(Fake::default());
        let board = Board::default();
        let (wanted, wanted_rx) = watch::channel(graphs);
        let (nodes, nodes_rx) = watch::channel(nodes);
        let task = Task(tokio::spawn(serve(
            wanted_rx,
            nodes_rx,
            fake.clone(),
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
                &ids.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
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
        assert!(rig.board.snapshot().is_empty());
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
            [("talk".to_owned(), Target::serial(8))]
        );
        let caption = status(&rig, "talk").unwrap();
        assert_eq!(caption.status, Status::Listening);
        assert_eq!(caption.text, "Hello there wor");
        assert_eq!(caption.stable, 5);
    }

    #[tokio::test(start_paused = true)]
    async fn an_output_graph_taps_the_monitor_of_its_sink() {
        let rig = rig(
            vec![node(3, NodeKind::Sink, "speakers", "Speakers")],
            vec![captions(
                "tv",
                Source::Output {
                    sink: "speakers".into(),
                },
            )],
        );
        settle().await;
        assert_eq!(
            *rig.fake.started.lock().unwrap(),
            [("tv".to_owned(), Target::sink_monitor("speakers"))]
        );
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
        assert!(caption.message.contains("Firefox"), "{}", caption.message);
        rig.nodes.send(vec![app(9, "Firefox")]).unwrap();
        settle().await;
        let started = rig.fake.started.lock().unwrap().clone();
        assert_eq!(started.last().unwrap().1, Target::serial(9));
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 1);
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
        assert!(rig.board.snapshot().is_empty());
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
            assert!(!caption.message.is_empty());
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
        assert_eq!(started.last().unwrap().1, Target::serial(8));
        assert_eq!(rig.fake.live.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_property_is_json_a_window_can_read() {
        let json = to_json(&[Caption {
            id: "talk".into(),
            name: "Talk".into(),
            status: Status::Waiting,
            message: "Gone".into(),
            text: "Hi".into(),
            stable: 2,
        }]);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap(),
            serde_json::json!({"captions":[{"id":"talk","name":"Talk","status":"waiting",
                "message":"Gone","text":"Hi","stable":2}]})
        );
    }
}
