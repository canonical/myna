//! Graphs as nodes and links: the stored form that follows the one in
//! [`crate::graphs`].
//!
//! The single [`KEY_GRAPHS`] key carries a versioned document. Version 1
//! stores source, model, steps and outputs; version 2 stores the nodes and
//! links of a [`Topology`]. [`parse`] runs pure migrations to the current
//! version, distinguishing unset, invalid and newer documents. Reading never
//! rewrites storage. [`StoredGraph::to_graph`] is the inverse for graphs that
//! came from [`StoredGraph::from_graph`].
//!
//! Node ids of a migrated graph are `source`, `speech`, `step-N` for the
//! steps every output shares, `out-K` for output K's sink and
//! `out-K-step-N` for the steps only it runs.

use serde::{Deserialize, Serialize};

use crate::graphs::{Graph, GraphStep, Kind, Model, Output, Sink, Source, Trigger};
use crate::topology::{Invalid, Link, Node, SINK_PREFIX, SOURCE, SPEECH, Topology};

pub use crate::graphs::KEY_GRAPHS;

/// The version written by every stored-topology writer.
pub const CURRENT_VERSION: u32 = 2;

/// Reading is pure: callers decide whether and when to persist a migration.
/// In particular, a newer document must not be replaced by shipped defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOutcome {
    Unset,
    Current(Vec<StoredGraph>),
    Newer { version: u32 },
    Invalid,
}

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

#[derive(Deserialize)]
struct DocumentV1 {
    graphs: Vec<Graph>,
}

/// Each variant represents one supported schema, before its next migration.
enum Versioned {
    V1(Vec<Graph>),
    V2(Vec<StoredGraph>),
}

fn migrate_v1(graphs: &[Graph]) -> Vec<StoredGraph> {
    graphs.iter().map(StoredGraph::from_graph).collect()
}

impl Versioned {
    fn into_current(mut self) -> Vec<StoredGraph> {
        loop {
            match self {
                Self::V1(graphs) => self = Self::V2(migrate_v1(&graphs)),
                Self::V2(graphs) => return graphs,
            }
        }
    }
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
        ("provider", model.provider.as_deref()),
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
                provider: speech.params.get("provider").cloned(),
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

/// Read the header before the body: a future schema is opaque, not invalid.
/// Only the empty `GSettings` default is unset; malformed text is invalid.
pub fn parse(json: &str) -> ReadOutcome {
    if json.is_empty() {
        return ReadOutcome::Unset;
    }
    let Ok(Header { version }) = serde_json::from_str(json) else {
        return ReadOutcome::Invalid;
    };
    if version > CURRENT_VERSION {
        return ReadOutcome::Newer { version };
    }
    let document = match version {
        1 => serde_json::from_str::<DocumentV1>(json).map(|d| Versioned::V1(d.graphs)),
        2 => serde_json::from_str::<Document>(json).map(|d| Versioned::V2(d.graphs)),
        _ => return ReadOutcome::Invalid,
    };
    match document {
        Ok(document) => ReadOutcome::Current(document.into_current()),
        Err(_) => ReadOutcome::Invalid,
    }
}

#[expect(
    clippy::expect_used,
    reason = "derived Serialize on Document cannot fail"
)]
pub fn to_json(graphs: &[StoredGraph]) -> String {
    let document = Document {
        version: CURRENT_VERSION,
        graphs: graphs.to_vec(),
    };
    serde_json::to_string(&document).expect("graphs serialize")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphs::{Graphs, caption_presets, presets};
    use crate::text::{self, Class, Implementation, Outcome, Tongue};

    #[test]
    fn version_fixtures_migrate_to_current_without_changing_input() {
        let v1 = include_str!("../tests/fixtures/v1.json");
        let v2 = include_str!("../tests/fixtures/v2.json");
        let ReadOutcome::Current(expected) = parse(v2) else {
            panic!("current fixture must read");
        };
        assert_eq!(parse(v1), ReadOutcome::Current(expected.clone()));
        assert_eq!(parse(&to_json(&expected)), ReadOutcome::Current(expected));
        assert_eq!(
            serde_json::from_str::<Header>(&to_json(&[]))
                .unwrap()
                .version,
            CURRENT_VERSION
        );
    }

    #[test]
    fn read_outcomes_preserve_unset_newer_and_invalid() {
        assert_eq!(parse(""), ReadOutcome::Unset);
        assert_eq!(parse("not json"), ReadOutcome::Invalid);
        assert_eq!(
            parse(include_str!("../tests/fixtures/newer.json")),
            ReadOutcome::Newer { version: 3 }
        );
        // A future document's body is deliberately opaque to this reader.
        assert_eq!(
            parse(r#"{"version":99,"future":true}"#),
            ReadOutcome::Newer { version: 99 }
        );
        for invalid in [
            include_str!("../tests/fixtures/invalid-version.json"),
            include_str!("../tests/fixtures/invalid-v1.json"),
            include_str!("../tests/fixtures/invalid-v2.json"),
            r#"{"graphs":[]}"#,
            r#"{"version":2}"#,
            " ",
        ] {
            assert_eq!(parse(invalid), ReadOutcome::Invalid, "{invalid}");
        }
        assert_eq!(
            parse(r#"{"version":2,"graphs":[]}"#),
            ReadOutcome::Current(vec![])
        );
    }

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
                    provider: Some("myna-parakeet".into()),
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
        let ReadOutcome::Current(read) = parse(v1) else {
            panic!("v1 must migrate");
        };
        let old = Graphs::parse(v1).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].to_graph().as_ref(), old.first());
        let shipped = Graphs::shipped();
        let json = shipped.to_json();
        let ReadOutcome::Current(migrated) = parse(&json) else {
            panic!("shipped graphs must migrate");
        };
        assert_eq!(
            migrated
                .iter()
                .map(|g| g.to_graph().unwrap())
                .collect::<Vec<_>>(),
            shipped.graphs
        );
    }

    #[test]
    fn a_v2_document_round_trips() {
        let stored: Vec<_> = shapes().iter().map(StoredGraph::from_graph).collect();
        assert_eq!(parse(&to_json(&stored)), ReadOutcome::Current(stored));
    }

    /// The legacy reader rejects a version 2 document rather than misreading it.
    #[test]
    fn the_v1_reader_never_misreads_a_v2_document() {
        let stored: Vec<_> = shapes().iter().map(StoredGraph::from_graph).collect();
        assert_eq!(Graphs::parse(&to_json(&stored)), None);
        assert_eq!(KEY_GRAPHS, "graphs");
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
            produces: Tongue::parse("fr"),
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
            Some(Outcome::Runs { produces, .. }) if *produces == Tongue::parse("fr")
        ));
    }
}
