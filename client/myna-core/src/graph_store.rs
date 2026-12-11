//! Graphs as nodes and links: the stored form that follows the one in
//! [`crate::graphs`].
//!
//! Version 1 stores a graph as source, model, steps and outputs, in the
//! `graphs` key, which the installed daemon reads and no newer build may
//! give another meaning. Version 2 stores the same graph as the nodes and
//! links of a [`Topology`], under [`KEY_GRAPHS_V2`]. [`parse`] reads
//! either, migrating version 1 on the way, so a setup saved by any build
//! still works; [`StoredGraph::from_graph`] is the migration and
//! [`StoredGraph::to_graph`] its inverse for graphs that came from it.
//!
//! Node ids of a migrated graph are `source`, `speech`, `step-N` for the
//! steps every output shares, `out-K` for output K's sink and
//! `out-K-step-N` for the steps only it runs.

use serde::{Deserialize, Serialize};

use crate::graphs::{Graph, GraphStep, Kind, Model, Output, Sink, Source, Trigger};
use crate::topology::{Invalid, Link, Node, Topology, SINK_PREFIX, SOURCE, SPEECH};

/// Where version 2 is stored: a key of its own, so a build that reads only
/// `graphs` never sees a document it would misread.
pub const KEY_GRAPHS_V2: &str = "graphs-v2";

pub const VERSION_V2: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredGraph {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Trigger>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub speaker_labels: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub links: Vec<Link>,
}

#[derive(Serialize, Deserialize)]
struct Document {
    version: u32,
    graphs: Vec<StoredGraph>,
}

#[derive(Deserialize)]
struct Header {
    version: u32,
}

fn with(mut node: Node, params: &[(&str, &str)]) -> Node {
    for (key, value) in params {
        node.params.insert((*key).to_owned(), (*value).to_owned());
    }
    node
}

fn source_node(source: &Source) -> Node {
    let node = Node::new("source", SOURCE);
    match source {
        Source::DefaultMic => with(node, &[("kind", "default-mic")]),
        Source::Mic { node: mic } => with(node, &[("kind", "mic"), ("node", mic)]),
        Source::App { name } => with(node, &[("kind", "app"), ("name", name)]),
        Source::File => with(node, &[("kind", "file")]),
    }
}

fn speech_node(model: &Model, language: &str) -> Node {
    let mut node = Node::new("speech", SPEECH);
    for (key, value) in [
        ("snap", model.snap.as_deref()),
        ("engine", model.engine.as_deref()),
        ("language", Some(language).filter(|l| !l.is_empty())),
    ] {
        if let Some(value) = value {
            node.params.insert(key.to_owned(), value.to_owned());
        }
    }
    node
}

fn step_node(id: &str, step: &GraphStep) -> Node {
    Node {
        id: id.to_owned(),
        spec: step.task.clone(),
        params: step.params.clone(),
        on: step.on,
    }
}

/// Add `node` to `nodes`, fed by `after`; its id.
fn append(nodes: &mut Vec<Node>, links: &mut Vec<Link>, node: Node, after: &str) -> String {
    links.push(Link {
        from: after.to_owned(),
        to: node.id.clone(),
    });
    let id = node.id.clone();
    nodes.push(node);
    id
}

fn sink_node(id: &str, sink: &Sink) -> Node {
    let node = |name: &str| Node::new(id, &format!("{SINK_PREFIX}{name}"));
    match sink {
        Sink::Type => node("type"),
        Sink::Captions => node("captions"),
        Sink::Clipboard => node("clipboard"),
        Sink::Speak => node("speak"),
        Sink::File { path, grant } => {
            let mut file = with(node("file"), &[("path", path)]);
            if let Some(grant) = grant {
                file.params.insert("grant".to_owned(), grant.clone());
            }
            file
        }
    }
}

impl StoredGraph {
    /// The migration: a version 1 graph is a tree whose root is the source
    /// and whose leaves are the outputs.
    pub fn from_graph(graph: &Graph) -> Self {
        let mut nodes = vec![
            source_node(&graph.source),
            speech_node(&graph.model, &graph.language),
        ];
        let mut links = Vec::new();
        let mut last = "speech".to_owned();
        links.push(Link {
            from: "source".to_owned(),
            to: "speech".to_owned(),
        });
        for (i, step) in graph.steps.iter().enumerate() {
            last = append(
                &mut nodes,
                &mut links,
                step_node(&format!("step-{i}"), step),
                &last,
            );
        }
        for (k, output) in graph.outputs.iter().enumerate() {
            let mut from = last.clone();
            for (j, step) in output.steps.iter().enumerate() {
                let id = format!("out-{k}-step-{j}");
                from = append(&mut nodes, &mut links, step_node(&id, step), &from);
            }
            append(
                &mut nodes,
                &mut links,
                sink_node(&format!("out-{k}"), &output.sink),
                &from,
            );
        }
        Self {
            id: graph.id.clone(),
            name: graph.name.clone(),
            kind: graph.kind,
            preset: graph.preset.clone(),
            trigger: graph.trigger.clone(),
            speaker_labels: graph.speaker_labels,
            voice: graph.voice.clone(),
            nodes,
            links,
        }
    }

    pub fn topology(&self) -> Result<Topology, Invalid> {
        Topology::new(self.nodes.clone(), self.links.clone())
    }

    fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    fn steps_named(&self, prefix: &str) -> Vec<GraphStep> {
        (0..)
            .map_while(|i| self.node(&format!("{prefix}{i}")))
            .map(|n| GraphStep {
                task: n.spec.clone(),
                on: n.on,
                params: n.params.clone(),
            })
            .collect()
    }

    fn source(&self) -> Option<Source> {
        let node = self.node("source")?;
        let param = |key: &str| node.params.get(key).cloned();
        match node.params.get("kind")?.as_str() {
            "default-mic" => Some(Source::DefaultMic),
            "mic" => Some(Source::Mic {
                node: param("node")?,
            }),
            "app" => Some(Source::App {
                name: param("name")?,
            }),
            "file" => Some(Source::File),
            _ => None,
        }
    }

    fn sink(&self, id: &str) -> Option<Sink> {
        let node = self.node(id)?;
        let param = |key: &str| node.params.get(key).cloned();
        match node.spec.strip_prefix(SINK_PREFIX)? {
            "type" => Some(Sink::Type),
            "captions" => Some(Sink::Captions),
            "clipboard" => Some(Sink::Clipboard),
            "speak" => Some(Sink::Speak),
            "file" => Some(Sink::File {
                path: param("path")?,
                grant: param("grant"),
            }),
            _ => None,
        }
    }

    /// The version 1 graph this came from. None for a graph that is not
    /// one `from_graph` makes: the candidate read off the node ids must
    /// migrate back to exactly these nodes and links.
    pub fn to_graph(&self) -> Option<Graph> {
        let speech = self.node("speech")?;
        let outputs = (0..)
            .map_while(|k| self.sink(&format!("out-{k}")).map(|sink| (k, sink)))
            .map(|(k, sink)| Output {
                sink,
                steps: self.steps_named(&format!("out-{k}-step-")),
            })
            .collect();
        let graph = Graph {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind,
            preset: self.preset.clone(),
            trigger: self.trigger.clone(),
            source: self.source()?,
            model: Model {
                snap: speech.params.get("snap").cloned(),
                engine: speech.params.get("engine").cloned(),
            },
            language: speech.params.get("language").cloned().unwrap_or_default(),
            steps: self.steps_named("step-"),
            outputs,
            speaker_labels: self.speaker_labels,
            voice: self.voice.clone(),
        };
        (Self::from_graph(&graph) == *self).then_some(graph)
    }
}

/// Read a stored document of version 1 (migrated) or 2; none for empty,
/// unreadable or newer text, as the version 1 reader does.
pub fn parse(json: &str) -> Option<Vec<StoredGraph>> {
    let Header { version } = serde_json::from_str(json).ok()?;
    match version {
        VERSION_V2 => Some(serde_json::from_str::<Document>(json).ok()?.graphs),
        _ => {
            let graphs = crate::graphs::Graphs::parse(json)?;
            Some(graphs.iter().map(StoredGraph::from_graph).collect())
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "derived Serialize on Document cannot fail"
)]
pub fn to_json(graphs: &[StoredGraph]) -> String {
    let document = Document {
        version: VERSION_V2,
        graphs: graphs.to_vec(),
    };
    serde_json::to_string(&document).expect("graphs serialize")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphs::{caption_presets, presets, Graphs, KEY_GRAPHS};
    use crate::text::{self, Class, Implementation, Outcome, Tongue};

    /// Every shape a version 1 graph can have, beyond the shipped presets.
    fn shapes() -> Vec<Graph> {
        let shared = GraphStep::new("text.cleanup").with("level", "high");
        let off = GraphStep {
            on: false,
            ..GraphStep::new("text.numbers")
        };
        let mut shapes = vec![
            Graph::new("plain", "Plain", vec![]),
            Graph::new("steps", "Steps", vec![shared.clone(), off.clone()]),
            Graph {
                source: Source::Mic { node: "usb".into() },
                model: Model {
                    snap: Some("myna-parakeet".into()),
                    engine: Some("gpu".into()),
                },
                language: "fr".into(),
                trigger: Some(Trigger::Shortcut {
                    keys: Some("<Super>k".into()),
                }),
                ..Graph::new("mic", "Mic", vec![shared.clone()])
            },
            Graph {
                kind: Kind::Captions,
                source: Source::App {
                    name: "Firefox".into(),
                },
                trigger: Some(Trigger::WhileOn),
                outputs: vec![Output {
                    sink: Sink::Captions,
                    steps: vec![],
                }],
                ..Graph::new("cap", "Cap", vec![])
            },
            Graph {
                kind: Kind::File,
                source: Source::File,
                outputs: vec![
                    Output {
                        sink: Sink::File {
                            path: "/home/u/Documents/Myna/a.txt".into(),
                            grant: Some("/run/user/1000/doc/x/a.txt".into()),
                        },
                        steps: vec![off],
                    },
                    Output {
                        sink: Sink::File {
                            path: "b.txt".into(),
                            grant: None,
                        },
                        steps: vec![],
                    },
                    Output {
                        sink: Sink::Clipboard,
                        steps: vec![shared.clone(), GraphStep::new("text.punctuation")],
                    },
                ],
                ..Graph::new("file", "File", vec![])
            },
            Graph {
                outputs: vec![],
                ..Graph::new("none", "No outputs", vec![shared])
            },
        ];
        shapes.push(Graph {
            voice: Some("en_US-norman-medium".into()),
            ..Graph::new("voiced", "Voiced", vec![])
        });
        shapes.extend(presets());
        shapes.extend(caption_presets());
        shapes
    }

    #[test]
    fn every_v1_shape_migrates_to_a_valid_topology_and_comes_back_unchanged() {
        for graph in shapes() {
            let stored = StoredGraph::from_graph(&graph);
            stored
                .topology()
                .unwrap_or_else(|e| panic!("{}: {e:?}", graph.id));
            assert_eq!(stored.to_graph().as_ref(), Some(&graph), "{}", graph.id);
        }
    }

    #[test]
    fn steps_before_the_outputs_and_steps_of_one_output_stay_apart() {
        let shared = Graph {
            steps: vec![GraphStep::new("text.cleanup")],
            ..Graph::new("a", "A", vec![])
        };
        let own = Graph {
            outputs: vec![Output {
                sink: Sink::Type,
                steps: vec![GraphStep::new("text.cleanup")],
            }],
            ..Graph::new("a", "A", vec![])
        };
        let (shared, own) = (
            StoredGraph::from_graph(&shared),
            StoredGraph::from_graph(&own),
        );
        assert_ne!(shared, own);
        assert_eq!(shared.to_graph().unwrap().steps.len(), 1);
        assert_eq!(own.to_graph().unwrap().outputs[0].steps.len(), 1);
    }

    #[test]
    fn a_node_that_is_not_a_migrated_one_has_no_v1_form() {
        let mut stored = StoredGraph::from_graph(&shapes().remove(1));
        stored.nodes.push(Node::new("extra", "text.cleanup"));
        assert_eq!(stored.to_graph(), None);
        let mut odd = StoredGraph::from_graph(&shapes().remove(0));
        odd.nodes[0].params.insert("kind".into(), "radio".into());
        assert_eq!(odd.to_graph(), None);
    }

    #[test]
    fn a_stored_v1_document_reads_as_the_graphs_it_always_did() {
        let v1 = r#"{"version":1,"graphs":[{"id":"g","name":"Mine","steps":[{"task":"text.numbers"}]}]}"#;
        let read = parse(v1).unwrap();
        let old = Graphs::parse(v1).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].to_graph().as_ref(), old.first());
        let shipped = Graphs::shipped();
        let json = shipped.to_json();
        let migrated = parse(&json).unwrap();
        assert_eq!(
            migrated
                .iter()
                .map(|g| g.to_graph().unwrap())
                .collect::<Vec<_>>(),
            shipped.graphs
        );
    }

    #[test]
    fn a_v2_document_round_trips_and_a_newer_or_broken_one_reads_as_unset() {
        let stored: Vec<_> = shapes().iter().map(StoredGraph::from_graph).collect();
        assert_eq!(parse(&to_json(&stored)), Some(stored));
        assert_eq!(parse(r#"{"version":3,"graphs":[]}"#), None);
        assert_eq!(parse("not json"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse(r#"{"version":2,"graphs":[{"id":"g"}]}"#), None);
    }

    /// The installed daemon reads only `graphs`: a version 2 document, even
    /// one that landed there, must read as unset rather than misread, and
    /// the new document lives in a key of its own.
    #[test]
    fn the_v1_reader_never_misreads_a_v2_document() {
        let stored: Vec<_> = shapes().iter().map(StoredGraph::from_graph).collect();
        assert_eq!(Graphs::parse(&to_json(&stored)), None);
        assert_ne!(KEY_GRAPHS_V2, KEY_GRAPHS);
    }

    #[test]
    fn a_migrated_interpreter_solves_each_output_from_the_text_it_is_fed() {
        let interpreter = presets()
            .into_iter()
            .find(|g| g.id == "interpreter")
            .unwrap();
        let topology = StoredGraph::from_graph(&interpreter).topology().unwrap();
        let translate = Implementation {
            task: "text.translate".into(),
            class: Class::Translate,
            accepts: Tongue::parse("en"),
            produces: Tongue::parse("es"),
            installed: true,
            latency_ms: 10,
            quality: 500,
        };
        let plan = text::solve_topology(
            &topology,
            &Tongue::parse("en"),
            &[translate],
            text::step_of_node,
        );
        let ids: Vec<_> = plan.keys().map(String::as_str).collect();
        assert_eq!(ids, ["out-1-step-0"]);
        assert!(matches!(
            plan.get("out-1-step-0"),
            Some(Outcome::Runs { produces, .. }) if *produces == Tongue::parse("es")
        ));
    }
}
