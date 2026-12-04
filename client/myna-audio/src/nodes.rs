//! What a caption source can be: applications playing audio, output devices
//! (their monitor carries everything they play) and microphones.
//!
//! An application is followed across the streams it creates (Firefox makes
//! one per media element, a player one per track), so what a setup stores is
//! the application's name, never a node id, a serial or a process id, and the
//! node to tap is resolved again whenever the last stream goes away.
//!
//! `map_node`, `group` and `resolve` are pure; [`AudioNodes`] feeds them from
//! the registry. [`crate::InputDevices`] is untouched and still lists
//! microphones only.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use myna_core::graphs::Source;
use myna_core::CaptureError;
use pipewire::{
    context::ContextRc,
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
    /// An output device (`Audio/Sink`), tapped at its monitor.
    Sink,
}

/// One node of the PipeWire graph that could be captured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioNode {
    /// `object.serial`: unique for the life of the PipeWire daemon, unlike
    /// the registry id, which is reused.
    pub serial: u64,
    pub kind: NodeKind,
    /// `node.name`, stable for a device, not for an application's stream.
    pub name: String,
    /// What the user recognises: the application name or the description.
    pub title: String,
    /// `media.name` of an application's stream, such as a tab or a track.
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
    pub subtitle: String,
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
const OWN: [&str; 3] = ["myna-dictate", "myna-captions", "myna-cue"];

/// Live enumeration of the audio nodes a caption source can be: the same
/// shape as [`crate::InputDevices`], with applications and outputs added.
///
/// A PipeWire loop thread watches the registry and publishes the full list on
/// a [`watch`] channel on every change, including a node starting or stopping
/// to run. Dropping the handle stops the thread. Read-only: no audio is
/// captured and nothing is persisted.
pub struct AudioNodes {
    nodes: watch::Receiver<Vec<AudioNode>>,
    _quit: mpsc::Sender<()>,
}

impl AudioNodes {
    /// Start watching the registry; `DeviceUnavailable` if the connection
    /// cannot be made.
    pub fn new() -> Result<Self, CaptureError> {
        let (tx, rx) = watch::channel(Vec::<AudioNode>::new());
        let (quit_tx, quit_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), CaptureError>>();
        std::thread::Builder::new()
            .name("myna-pw-nodes".into())
            .spawn(move || run_registry(tx, quit_rx, ready_tx))
            .expect("spawning the PipeWire node-registry thread");
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                nodes: rx,
                _quit: quit_tx,
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(CaptureError::DeviceUnavailable(
                "PipeWire node-registry thread exited before signaling readiness".into(),
            )),
        }
    }

    /// The current nodes (empty, not an error, when there are none).
    pub fn list(&self) -> Vec<AudioNode> {
        self.nodes.borrow().clone()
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

fn run_registry(
    tx: watch::Sender<Vec<AudioNode>>,
    quit_rx: mpsc::Receiver<()>,
    ready_tx: mpsc::Sender<Result<(), CaptureError>>,
) {
    let fail = |what: &str, e: &dyn std::fmt::Display| {
        let _ = ready_tx.send(Err(CaptureError::DeviceUnavailable(format!(
            "cannot {what}: {e}"
        ))));
    };
    let main_loop = match MainLoopRc::new(None) {
        Ok(l) => l,
        Err(e) => return fail("create PipeWire loop", &e),
    };
    let context = match ContextRc::new(&main_loop, None) {
        Ok(c) => c,
        Err(e) => return fail("create PipeWire context", &e),
    };
    let core = match context.connect_rc(None) {
        Ok(c) => c,
        Err(e) => return fail("connect to PipeWire", &e),
    };
    let registry = match core.get_registry_rc() {
        Ok(r) => r,
        Err(e) => return fail("get PipeWire registry", &e),
    };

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
        let known = known.clone();
        move || {
            let mut list: Vec<AudioNode> = known.borrow().values().cloned().collect();
            list.sort_by_key(|n| n.serial);
            let _ = tx.send(list);
        }
    };

    let _listener = registry
        .add_listener_local()
        .global({
            let known = known.clone();
            let bound = bound.clone();
            let publish = publish.clone();
            let registry_slot = registry_slot.clone();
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
                // Whether a node is running is not in its registry
                // properties, only in its info.
                let Some(Ok(proxy)) = registry_slot
                    .borrow()
                    .as_ref()
                    .map(|r| r.bind::<Node, _>(global))
                else {
                    return;
                };
                let id = global.id;
                let listener = proxy
                    .add_listener_local()
                    .info({
                        let known = known.clone();
                        let publish = publish.clone();
                        move |info| {
                            let running = matches!(info.state(), NodeState::Running);
                            let changed = known.borrow_mut().get_mut(&id).is_some_and(|n| {
                                let changed = n.running != running;
                                n.running = running;
                                changed
                            });
                            if changed {
                                publish();
                            }
                        }
                    })
                    .register();
                bound.borrow_mut().insert(
                    id,
                    Bound {
                        _node: proxy,
                        _listener: listener,
                    },
                );
            }
        })
        .global_remove({
            let known = known.clone();
            let bound = bound.clone();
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
        move |_| match quit_rx.try_recv() {
            Ok(()) | Err(mpsc::TryRecvError::Disconnected) => main_loop.quit(),
            Err(mpsc::TryRecvError::Empty) => {}
        }
    });
    let _ = timer
        .update_timer(
            Some(Duration::from_millis(100)),
            Some(Duration::from_millis(100)),
        )
        .into_result();

    let _ = ready_tx.send(Ok(()));
    main_loop.run();
    registry_slot.borrow_mut().take();
    drop(timer);
}

/// Map a registry node's properties to an [`AudioNode`], or `None` if it is
/// not something a caption source can be. `lookup` returns a property by key,
/// so this stays pure and testable without a PipeWire connection.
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
        "Audio/Sink" => (
            NodeKind::Sink,
            prop("node.description")
                .or(node_name)
                .filter(|_| node_name.is_some())?,
        ),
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

/// The stream to tap for an application now: a running one if there is one,
/// else the newest.
fn newest_of<'a>(nodes: impl Iterator<Item = &'a AudioNode>) -> Option<&'a AudioNode> {
    nodes.max_by_key(|n| (n.running, n.serial))
}

/// What the user can pick: one choice per application however many streams it
/// has, one per output device and one per microphone. Applications first,
/// then microphones, then outputs; what is playing before what is not.
pub fn group(nodes: &[AudioNode]) -> Vec<Choice> {
    let mut choices: Vec<Choice> = Vec::new();
    for kind in [NodeKind::App, NodeKind::Mic, NodeKind::Sink] {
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
            let (source, label, subtitle) = match kind {
                NodeKind::App => (
                    Source::App {
                        name: key.to_owned(),
                    },
                    best.title.clone(),
                    best.media.clone(),
                ),
                NodeKind::Mic => (
                    Source::Mic {
                        node: key.to_owned(),
                    },
                    best.title.clone(),
                    String::new(),
                ),
                NodeKind::Sink => (
                    Source::Output {
                        sink: key.to_owned(),
                    },
                    format!("{} output", best.title),
                    String::new(),
                ),
            };
            choices.push(Choice {
                source,
                kind,
                label,
                subtitle,
                running: of_key().any(|n| n.running),
            });
        }
    }
    choices.sort_by(|a, b| {
        let rank = |k: NodeKind| match k {
            NodeKind::App => 0,
            NodeKind::Mic => 1,
            NodeKind::Sink => 2,
        };
        (rank(a.kind), !a.running, &a.label).cmp(&(rank(b.kind), !b.running, &b.label))
    });
    choices
}

/// The node a stored source names, now. Only ever what the source names: an
/// application by name across its streams, a microphone or output by its
/// `node.name`, and nothing else whatever else the graph holds.
pub fn resolve(nodes: &[AudioNode], source: &Source) -> Resolved {
    match source {
        Source::DefaultMic => Resolved::Default,
        Source::File => Resolved::Gone,
        Source::App { name } => newest_of(
            nodes
                .iter()
                .filter(|n| n.kind == NodeKind::App && n.title == *name),
        )
        .map_or(Resolved::Gone, |n| Resolved::Node(Target::serial(n.serial))),
        Source::Mic { node } => nodes
            .iter()
            .find(|n| n.kind == NodeKind::Mic && n.name == *node)
            .map_or(Resolved::Gone, |n| Resolved::Node(Target::name(&n.name))),
        Source::Output { sink } => nodes
            .iter()
            .find(|n| n.kind == NodeKind::Sink && n.name == *sink)
            .map_or(Resolved::Gone, |n| {
                Resolved::Node(Target::sink_monitor(&n.name))
            }),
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
    fn map_node_keeps_apps_mics_and_sinks_and_skips_the_rest() {
        let kinds: Vec<_> = nodes().iter().map(|n| (n.serial, n.kind)).collect();
        assert_eq!(
            kinds,
            [
                (10, NodeKind::Sink),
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

    #[test]
    fn map_node_needs_a_serial() {
        let p: Props = [("media.class", "Audio/Sink"), ("node.name", "x")]
            .into_iter()
            .collect();
        assert!(map_node(|k| p.get(k).copied()).is_none());
    }

    #[test]
    fn an_application_is_named_by_application_name_then_node_name() {
        let n = nodes();
        assert_eq!(n[1].title, "Firefox");
        assert_eq!(n[5].title, "mpv-stream");
        assert_eq!(n[1].media, "Old tab");
    }

    #[test]
    fn an_application_is_one_choice_however_many_streams() {
        let choices = group(&running(nodes(), &[15]));
        let shown: Vec<_> = choices
            .iter()
            .map(|c| (c.label.as_str(), c.subtitle.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Firefox", "Meet"),
                ("mpv-stream", "song"),
                ("Headset", ""),
                ("Speakers output", ""),
            ]
        );
        assert_eq!(choices[0].source, app("Firefox"));
        assert_eq!(choices[2].source, Source::Mic { node: "mic".into() });
        assert_eq!(choices[3].source, Source::Output { sink: "spk".into() });
    }

    #[test]
    fn a_running_application_sorts_first() {
        let choices = group(&running(nodes(), &[18]));
        assert_eq!(choices[0].label, "mpv-stream");
        assert!(choices[0].running);
    }

    #[test]
    fn resolve_prefers_the_running_stream_then_the_newest() {
        let n = running(nodes(), &[15]);
        assert_eq!(
            resolve(&n, &app("Firefox")),
            Resolved::Node(Target::serial(15))
        );
        assert_eq!(
            resolve(&nodes(), &app("Firefox")),
            Resolved::Node(Target::serial(17))
        );
    }

    #[test]
    fn resolve_gives_a_mic_by_name_and_an_output_as_its_monitor() {
        let mic = Source::Mic { node: "mic".into() };
        let out = Source::Output { sink: "spk".into() };
        assert_eq!(
            resolve(&nodes(), &mic),
            Resolved::Node(Target {
                kind: TargetKind::Name,
                value: "mic".into()
            })
        );
        assert_eq!(
            resolve(&nodes(), &out),
            Resolved::Node(Target {
                kind: TargetKind::SinkMonitor,
                value: "spk".into()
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
        assert_eq!(
            resolve(
                &nodes(),
                &Source::Output {
                    sink: "hdmi".into()
                }
            ),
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
        let by_serial = |s: u64| n.iter().find(|x| x.serial == s).unwrap();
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
            assert_eq!(t.kind, TargetKind::Serial, "{name}");
            let serial: u64 = t.value.parse().unwrap();
            assert_eq!(by_serial(serial).kind, NodeKind::App);
            assert_eq!(by_serial(serial).title, name);
        }
        for name in ["mic", "spk", "Firefox", "Headset"] {
            let Resolved::Node(t) = resolve(&n, &Source::Mic { node: name.into() }) else {
                continue;
            };
            assert_eq!((t.kind, t.value.as_str()), (TargetKind::Name, name));
            by_name(NodeKind::Mic, name);
        }
        for name in ["spk", "mic", "Firefox", "Speakers"] {
            let Resolved::Node(t) = resolve(&n, &Source::Output { sink: name.into() }) else {
                continue;
            };
            assert_eq!((t.kind, t.value.as_str()), (TargetKind::SinkMonitor, name));
            by_name(NodeKind::Sink, name);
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
