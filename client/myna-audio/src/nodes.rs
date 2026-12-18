//! What a caption source can be: applications playing audio, and the
//! microphones dictation lists.
//!
//! An application is followed across the streams it creates (Firefox makes
//! one per media element, a player one per track), so what a setup stores is
//! the application's name, never a node id, a serial or a process id, and the
//! node to tap is resolved again whenever the last stream goes away.
//!
//! `map_node`, `group` and `resolve` are pure; [`AudioNodes`] feeds them from
//! the registry. [`crate::InputDevices`] is untouched and still lists
//! microphones only.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use myna_core::CaptureError;
use myna_graphs::graphs::Source;
use pipewire::{
    context::ContextRc,
    core::{CoreRc, PW_ID_CORE},
    main_loop::MainLoopRc,
    node::{Node, NodeListener, NodeState},
    registry::RegistryRc,
    types::ObjectType,
};
use tokio::sync::watch;

use crate::backend::Target;

/// What kind of node it is, as far as picking a source goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// An application's playback stream (`Stream/Output/Audio`).
    App,
    /// A capture device (`Audio/Source`).
    Mic,
}

/// One node of the `PipeWire` graph that could be captured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioNode {
    /// `object.serial`: unique for the life of the `PipeWire` daemon, unlike
    /// the registry id, which is reused.
    pub serial: u64,
    pub kind: NodeKind,
    /// `node.name`, stable for a device, not for an application's stream.
    pub name: String,
    /// What the user recognises: the application name or the description.
    pub title: String,
    /// `media.name` of an application's stream, such as a tab or a track.
    /// Not in the registry properties either: the watcher fills it in from
    /// node info.
    pub media: String,
    /// The node is processing audio now. Not in the registry properties, so
    /// [`map_node`] says false and the watcher fills it in from node info.
    pub running: bool,
}

/// One thing the user can pick: an application across its streams, an output
/// device or a microphone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// What a setup stores when this is picked.
    pub source: Source,
    pub kind: NodeKind,
    pub label: String,
    pub running: bool,
}

/// Where a stored [`Source`] stands in the graph now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    /// The source needs no node: the system default microphone.
    Default,
    /// The node to capture from.
    Node(Target),
    /// Nothing in the graph is it: unplugged, closed, or not a node at all.
    Gone,
}

/// Node names of Myna's own streams; capturing them would loop.
const OWN: [&str; 4] = ["myna-dictate", "myna-captions", "myna-cue", "myna-speech"];

/// Live enumeration of the audio nodes a caption source can be: the same
/// shape as [`crate::InputDevices`], with applications and outputs added.
///
/// A `PipeWire` loop thread watches the registry and publishes the full list on
/// a [`watch`] channel on every change, including a node starting or stopping
/// to run. Dropping the handle stops the thread. Read-only: no audio is
/// captured and nothing is persisted.
///
/// The handle outlives the `PipeWire` daemon: while none answers the list is
/// empty, and the thread keeps trying to connect.
#[derive(Debug)]
pub struct AudioNodes {
    nodes: watch::Receiver<Vec<AudioNode>>,
    connected: Arc<AtomicBool>,
    _quit: mpsc::Sender<()>,
}

impl AudioNodes {
    /// Start watching the registry, now or once `PipeWire` is up;
    /// `DeviceUnavailable` if the watcher thread cannot start.
    pub fn new() -> Result<Self, CaptureError> {
        Self::watching(None)
    }

    /// Watch a specific daemon remote instead of the session default.
    pub fn with_remote(remote: impl Into<String>) -> Result<Self, CaptureError> {
        Self::watching(Some(remote.into()))
    }

    fn watching(remote: Option<String>) -> Result<Self, CaptureError> {
        let (tx, rx) = watch::channel(Vec::<AudioNode>::new());
        let (quit_tx, quit_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let connected = Arc::new(AtomicBool::new(false));
        let watcher = Watcher {
            remote,
            nodes: tx,
            connected: Arc::clone(&connected),
        };
        std::thread::Builder::new()
            .name("myna-pw-nodes".into())
            .spawn(move || watcher.run(quit_rx, &ready_tx))
            .map_err(|e| {
                CaptureError::DeviceUnavailable(format!(
                    "spawning the PipeWire node-registry thread: {e}"
                ))
            })?;
        ready_rx.recv().map_err(|e| {
            CaptureError::DeviceUnavailable(format!(
                "the PipeWire node-registry thread exited before it was ready: {e}"
            ))
        })?;
        Ok(Self {
            nodes: rx,
            connected,
            _quit: quit_tx,
        })
    }

    /// The current nodes (empty, not an error, when there are none).
    pub fn list(&self) -> Vec<AudioNode> {
        self.nodes.borrow().clone()
    }

    /// Whether `PipeWire` answers now; while it does not, the list is empty.
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// The latest list, updating live as nodes come, go and start playing.
    pub fn watch(&self) -> watch::Receiver<Vec<AudioNode>> {
        self.nodes.clone()
    }
}

/// A node we hold a proxy and an info listener for, so its state is seen.
struct Bound {
    _node: Node,
    _listener: NodeListener,
}

fn connect_registry(
    remote: Option<&str>,
) -> Result<(MainLoopRc, ContextRc, CoreRc, RegistryRc), CaptureError> {
    let err = |what: &str, e: &dyn std::fmt::Display| {
        CaptureError::DeviceUnavailable(format!("cannot {what}: {e}"))
    };
    let main_loop = MainLoopRc::new(None).map_err(|e| err("create PipeWire loop", &e))?;
    let (context, core) = crate::native::connect_core(&main_loop, remote)?;
    let registry = core
        .get_registry_rc()
        .map_err(|e| err("get PipeWire registry", &e))?;
    Ok((main_loop, context, core, registry))
}

fn bind_node_info(
    registry_slot: &RefCell<Option<RegistryRc>>,
    global: &pipewire::registry::GlobalObject<&pipewire::spa::utils::dict::DictRef>,
    known: &Rc<RefCell<HashMap<u32, AudioNode>>>,
    publish: &(impl Fn() + Clone + 'static),
) -> Option<Bound> {
    // Whether a node is running, and its media.name, are not
    // in its registry properties, only in its info.
    let proxy = registry_slot
        .borrow()
        .as_ref()?
        .bind::<Node, _>(global)
        .ok()?;
    let id = global.id;
    let listener = proxy
        .add_listener_local()
        .info({
            let known = Rc::clone(known);
            let publish = publish.clone();
            move |info| {
                let running = matches!(info.state(), NodeState::Running);
                // An update without properties keeps the name.
                let media = info.props().and_then(|p| p.get("media.name"));
                let changed = known.borrow_mut().get_mut(&id).is_some_and(|n| {
                    let mut changed = n.running != running;
                    n.running = running;
                    if let Some(media) = media.filter(|m| *m != n.media) {
                        media.clone_into(&mut n.media);
                        changed = true;
                    }
                    changed
                });
                if changed {
                    publish();
                }
            }
        })
        .register();
    Some(Bound {
        _node: proxy,
        _listener: listener,
    })
}

/// How long after losing `PipeWire` before the first attempt to reconnect,
/// doubled on each failure up to [`RETRY_MAX`].
const RETRY_MIN: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(5);

/// Why one connection's watch ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// The handle was dropped.
    Quit,
    /// `PipeWire` went away.
    Lost,
}

/// The node-registry thread: one connection after another.
struct Watcher {
    remote: Option<String>,
    nodes: watch::Sender<Vec<AudioNode>>,
    connected: Arc<AtomicBool>,
}

impl Watcher {
    /// Watch until the handle goes, signalling `ready` once the first attempt
    /// to connect is settled either way.
    fn run(self, quit: mpsc::Receiver<()>, ready: &mpsc::Sender<()>) {
        let quit = Rc::new(quit);
        let mut retry = RETRY_MIN;
        let mut waiting = false;
        loop {
            match connect_registry(self.remote.as_deref()) {
                Ok(connection) => {
                    if waiting {
                        myna_core::info_log!("audio", "node watcher: connected to PipeWire");
                    }
                    self.connected.store(true, Ordering::Release);
                    let _first = ready.send(());
                    let since = Instant::now();
                    let ended = watch_registry(connection, &self.nodes, &quit);
                    self.connected.store(false, Ordering::Release);
                    if ended == Ended::Quit {
                        return;
                    }
                    self.nodes.send_replace(Vec::new());
                    myna_core::info_log!("audio", "node watcher: lost PipeWire, reconnecting");
                    // One that drops every connection at once is not hammered.
                    if since.elapsed() > RETRY_MAX {
                        retry = RETRY_MIN;
                    }
                }
                Err(e) => {
                    if !waiting {
                        myna_core::info_log!("audio", "node watcher: waiting for PipeWire ({e})");
                    }
                    let _first = ready.send(());
                }
            }
            waiting = true;
            if !matches!(
                quit.recv_timeout(retry),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                return;
            }
            retry = (retry * 2).min(RETRY_MAX);
        }
    }
}

/// Publish the nodes of one connection to `tx` until it is lost or `quit`.
fn watch_registry(
    (main_loop, _context, core, registry): (MainLoopRc, ContextRc, CoreRc, RegistryRc),
    tx: &watch::Sender<Vec<AudioNode>>,
    quit: &Rc<mpsc::Receiver<()>>,
) -> Ended {
    let ended = Rc::new(Cell::new(Ended::Quit));
    let _core_listener = core
        .add_listener_local()
        .error({
            let main_loop = main_loop.clone();
            let ended = Rc::clone(&ended);
            move |id, _seq, res, _message| {
                // Other errors are about one object, such as a node that went
                // before it was bound.
                let kind = std::io::Error::from_raw_os_error(-res).kind();
                if id == PW_ID_CORE && kind == std::io::ErrorKind::BrokenPipe {
                    ended.set(Ended::Lost);
                    main_loop.quit();
                }
            }
        })
        .register();

    // Registry id to node, so a removal (which carries only the id) drops the
    // right one.
    // The callback needs the registry to bind nodes, and the registry holds
    // the callback: the slot is emptied after the loop so the pair, and the
    // connection under them, are freed.
    let registry_slot: Rc<RefCell<Option<RegistryRc>>> =
        Rc::new(RefCell::new(Some(registry.clone())));
    let known: Rc<RefCell<HashMap<u32, AudioNode>>> = Rc::default();
    let bound: Rc<RefCell<HashMap<u32, Bound>>> = Rc::default();
    let publish = {
        let known = Rc::clone(&known);
        let tx = tx.clone();
        move || {
            let mut list: Vec<AudioNode> = known.borrow().values().cloned().collect();
            list.sort_by_key(|n| n.serial);
            if tx.send(list).is_err() {
                myna_core::dbg_log!("audio", "node watcher receiver dropped");
            }
        }
    };

    let _listener = registry
        .add_listener_local()
        .global({
            let known = Rc::clone(&known);
            let bound = Rc::clone(&bound);
            let publish = publish.clone();
            let registry_slot = Rc::clone(&registry_slot);
            move |global| {
                if global.type_ != ObjectType::Node {
                    return;
                }
                let Some(props) = &global.props else { return };
                let Some(node) = map_node(|k| props.get(k)) else {
                    return;
                };
                known.borrow_mut().insert(global.id, node);
                publish();
                if let Some(entry) = bind_node_info(&registry_slot, global, &known, &publish) {
                    bound.borrow_mut().insert(global.id, entry);
                }
            }
        })
        .global_remove({
            let known = Rc::clone(&known);
            let bound = Rc::clone(&bound);
            move |id| {
                bound.borrow_mut().remove(&id);
                if known.borrow_mut().remove(&id).is_some() {
                    publish();
                }
            }
        })
        .register();

    let timer = main_loop.loop_().add_timer({
        let main_loop = main_loop.clone();
        let quit = Rc::clone(quit);
        move |_| match quit.try_recv() {
            Ok(()) | Err(mpsc::TryRecvError::Disconnected) => main_loop.quit(),
            Err(mpsc::TryRecvError::Empty) => {}
        }
    });
    drop(
        timer
            .update_timer(
                Some(Duration::from_millis(100)),
                Some(Duration::from_millis(100)),
            )
            .into_result(),
    );

    main_loop.run();
    registry_slot.borrow_mut().take();
    drop(timer);
    ended.get()
}

/// Map a registry node's properties to an [`AudioNode`], or `None` if it is
/// not something a caption source can be. `lookup` returns a property by key,
/// so this stays pure and testable without a `PipeWire` connection.
pub(crate) fn map_node<'a>(lookup: impl Fn(&str) -> Option<&'a str>) -> Option<AudioNode> {
    let prop = |k: &str| lookup(k).filter(|s| !s.is_empty());
    let serial = prop("object.serial")?.parse().ok()?;
    let node_name = prop("node.name");
    let (kind, title) = match prop("media.class")? {
        "Stream/Output/Audio" => {
            if node_name.is_some_and(|n| OWN.contains(&n)) {
                return None;
            }
            let title = prop("application.name")
                .or(node_name)
                .unwrap_or("Unknown application");
            (NodeKind::App, title)
        }
        "Audio/Source" => {
            if node_name.is_some_and(|n| n.ends_with(".monitor")) {
                return None;
            }
            (
                NodeKind::Mic,
                prop("node.description")
                    .or(prop("node.nick"))
                    .or(node_name)
                    .filter(|_| node_name.is_some())?,
            )
        }
        _ => return None,
    };
    Some(AudioNode {
        serial,
        kind,
        name: node_name.unwrap_or_default().to_owned(),
        title: title.to_owned(),
        media: prop("media.name").unwrap_or_default().to_owned(),
        running: false,
    })
}

/// The stream that stands for an application's choice: a running one if there
/// is one, else the newest.
fn newest_of<'a>(nodes: impl Iterator<Item = &'a AudioNode>) -> Option<&'a AudioNode> {
    nodes.max_by_key(|n| (n.running, n.serial))
}

/// What the user can pick: one choice per application however many streams it
/// has and one per microphone. Applications first, then microphones; what is
/// playing before what is not.
pub fn group(nodes: &[AudioNode]) -> Vec<Choice> {
    let mut choices: Vec<Choice> = Vec::new();
    for kind in [NodeKind::App, NodeKind::Mic] {
        let mut keys: Vec<&str> = Vec::new();
        for node in nodes.iter().filter(|n| n.kind == kind) {
            let key = if kind == NodeKind::App {
                &node.title
            } else {
                &node.name
            };
            if !keys.contains(&key.as_str()) {
                keys.push(key);
            }
        }
        for key in keys {
            let of_key = || {
                nodes.iter().filter(move |n| {
                    n.kind == kind
                        && (if kind == NodeKind::App {
                            &n.title
                        } else {
                            &n.name
                        }) == key
                })
            };
            let Some(best) = newest_of(of_key()) else {
                continue;
            };
            let (source, label) = match kind {
                NodeKind::App => (
                    Source::App {
                        name: key.to_owned(),
                    },
                    best.title.clone(),
                ),
                NodeKind::Mic => (
                    Source::Mic {
                        node: key.to_owned(),
                    },
                    best.title.clone(),
                ),
            };
            choices.push(Choice {
                source,
                kind,
                label,
                running: of_key().any(|n| n.running),
            });
        }
    }
    choices.sort_by(|a, b| {
        let rank = |k: NodeKind| match k {
            NodeKind::App => 0,
            NodeKind::Mic => 1,
        };
        (rank(a.kind), !a.running, &a.label).cmp(&(rank(b.kind), !b.running, &b.label))
    });
    choices
}

/// The node a stored source names, now. Only ever what the source names: an
/// application by name across its streams, a microphone by its
/// `node.name`, and nothing else whatever else the graph holds.
pub fn resolve(nodes: &[AudioNode], source: &Source) -> Resolved {
    match source {
        Source::DefaultMic => Resolved::Default,
        Source::File => Resolved::Gone,
        Source::App { name } => {
            if nodes
                .iter()
                .any(|n| n.kind == NodeKind::App && n.title == *name)
            {
                Resolved::Node(Target::app(name))
            } else {
                Resolved::Gone
            }
        }
        Source::Mic { node } => nodes
            .iter()
            .find(|n| n.kind == NodeKind::Mic && n.name == *node)
            .map_or(Resolved::Gone, |n| Resolved::Node(Target::name(&n.name))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::TargetKind;
    use std::collections::HashMap;

    type Props = HashMap<&'static str, &'static str>;

    /// The prototype's `pw-dump` fixture (myna-captions src/nodes.rs), as the
    /// registry properties of each node.
    fn graph() -> Vec<Props> {
        let p = |pairs: &[(&'static str, &'static str)]| pairs.iter().copied().collect::<Props>();
        vec![
            p(&[
                ("media.class", "Audio/Sink"),
                ("object.serial", "10"),
                ("node.name", "spk"),
                ("node.description", "Speakers"),
            ]),
            p(&[
                ("media.class", "Stream/Output/Audio"),
                ("object.serial", "11"),
                ("application.name", "Firefox"),
                ("media.name", "Old tab"),
            ]),
            p(&[
                ("media.class", "Stream/Output/Audio"),
                ("object.serial", "15"),
                ("application.name", "Firefox"),
                ("media.name", "Meet"),
            ]),
            p(&[
                ("media.class", "Audio/Source"),
                ("object.serial", "12"),
                ("node.name", "mic"),
                ("node.description", "Headset"),
            ]),
            p(&[
                ("media.class", "Stream/Output/Audio"),
                ("object.serial", "16"),
                ("node.name", "myna-captions"),
            ]),
            p(&[
                ("media.class", "Stream/Output/Audio"),
                ("object.serial", "17"),
                ("application.name", "Firefox"),
                ("media.name", "Other tab"),
            ]),
            p(&[
                ("media.class", "Stream/Output/Audio"),
                ("object.serial", "18"),
                ("node.name", "mpv-stream"),
                ("media.name", "song"),
            ]),
            p(&[("media.class", "Video/Source"), ("object.serial", "19")]),
        ]
    }

    fn nodes() -> Vec<AudioNode> {
        graph()
            .iter()
            .filter_map(|p| map_node(|k| p.get(k).copied()))
            .collect()
    }

    fn running(mut nodes: Vec<AudioNode>, serials: &[u64]) -> Vec<AudioNode> {
        for n in &mut nodes {
            n.running = serials.contains(&n.serial);
        }
        nodes
    }

    fn app(name: &str) -> Source {
        Source::App { name: name.into() }
    }

    #[test]
    fn map_node_keeps_apps_and_mics_and_skips_the_rest() {
        let kinds: Vec<_> = nodes().iter().map(|n| (n.serial, n.kind)).collect();
        assert_eq!(
            kinds,
            [
                (11, NodeKind::App),
                (15, NodeKind::App),
                (12, NodeKind::Mic),
                (17, NodeKind::App),
                (18, NodeKind::App),
            ]
        );
    }

    #[test]
    fn map_node_skips_myna_own_streams() {
        for own in OWN {
            let p: Props = [
                ("media.class", "Stream/Output/Audio"),
                ("object.serial", "1"),
                ("node.name", own),
            ]
            .into_iter()
            .collect();
            assert!(map_node(|k| p.get(k).copied()).is_none(), "{own}");
        }
    }

    /// Read aloud plays as `myna-speech`: a captions source that could pick
    /// it would caption its own voice.
    #[test]
    fn the_read_aloud_stream_is_never_a_caption_source() {
        assert!(OWN.contains(&"myna-speech"));
    }

    #[test]
    fn map_node_needs_a_serial() {
        let p: Props = [("media.class", "Audio/Source"), ("node.name", "x")]
            .into_iter()
            .collect();
        assert!(map_node(|k| p.get(k).copied()).is_none());
    }

    #[test]
    fn an_application_is_named_by_application_name_then_node_name() {
        let n = nodes();
        assert_eq!(n[0].title, "Firefox");
        assert_eq!(n[4].title, "mpv-stream");
        assert_eq!(n[0].media, "Old tab");
    }

    #[test]
    fn an_application_is_one_choice_however_many_streams() {
        let choices = group(&running(nodes(), &[15]));
        let shown: Vec<_> = choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(shown, ["Firefox", "mpv-stream", "Headset"]);
        assert_eq!(choices[0].source, app("Firefox"));
        assert_eq!(choices[2].source, Source::Mic { node: "mic".into() });
    }

    #[test]
    fn a_running_application_sorts_first() {
        let choices = group(&running(nodes(), &[18]));
        assert_eq!(choices[0].label, "mpv-stream");
        assert!(choices[0].running);
    }

    #[test]
    fn an_application_resolves_by_name_across_all_its_streams() {
        assert_eq!(
            resolve(&nodes(), &app("Firefox")),
            Resolved::Node(Target::app("Firefox"))
        );
    }

    #[test]
    fn resolve_gives_a_mic_by_name() {
        let mic = Source::Mic { node: "mic".into() };
        assert_eq!(
            resolve(&nodes(), &mic),
            Resolved::Node(Target {
                kind: TargetKind::Name,
                value: "mic".into()
            })
        );
    }

    #[test]
    fn resolve_says_gone_for_what_is_not_there() {
        assert_eq!(resolve(&nodes(), &app("Spotify")), Resolved::Gone);
        assert_eq!(
            resolve(&nodes(), &Source::Mic { node: "usb".into() }),
            Resolved::Gone
        );
        assert_eq!(resolve(&nodes(), &Source::File), Resolved::Gone);
        assert_eq!(resolve(&[], &app("Firefox")), Resolved::Gone);
    }

    #[test]
    fn the_default_mic_names_no_node() {
        assert_eq!(resolve(&nodes(), &Source::DefaultMic), Resolved::Default);
    }

    /// Privacy: the plug sees every node, so what a stored source resolves to
    /// must be only what it names, whatever else is in the graph.
    #[test]
    fn resolve_never_yields_a_node_the_source_does_not_name() {
        let n = running(nodes(), &[10, 12, 15, 18]);
        let by_name =
            |kind, name: &str| n.iter().find(|x| x.kind == kind && x.name == name).unwrap();
        for name in [
            "Firefox",
            "mpv-stream",
            "mic",
            "spk",
            "myna-captions",
            "Speakers",
        ] {
            let Resolved::Node(t) = resolve(&n, &app(name)) else {
                continue;
            };
            assert_eq!((t.kind, t.value.as_str()), (TargetKind::App, name));
            assert!(n.iter().any(|x| x.kind == NodeKind::App && x.title == name));
        }
        for name in ["mic", "spk", "Firefox", "Headset"] {
            let Resolved::Node(t) = resolve(&n, &Source::Mic { node: name.into() }) else {
                continue;
            };
            assert_eq!((t.kind, t.value.as_str()), (TargetKind::Name, name));
            by_name(NodeKind::Mic, name);
        }
        // A mic never answers for an application of the same name, nor the
        // reverse.
        assert_eq!(resolve(&n, &app("mic")), Resolved::Gone);
        assert_eq!(
            resolve(
                &n,
                &Source::Mic {
                    node: "Firefox".into()
                }
            ),
            Resolved::Gone
        );
    }
}
