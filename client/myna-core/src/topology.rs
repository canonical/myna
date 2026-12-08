//! What flows between the nodes of a processing graph, and the shape of
//! the wiring.
//!
//! A [`PortType`] is what a link carries: audio, text or events. A
//! [`NodeSpec`] is what a node does with them: the types it accepts, the
//! types it makes and, for a node that may or may not have its output
//! used, one set of output ports per variant. A [`Topology`] is the nodes
//! and links of one graph, checked to be a forest with one link into each
//! input, which is what the solver walks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::text::{Class, Tongue};

/// What a control link announces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EventKind {
    Skip,
    Level,
    Start,
    Stop,
}

/// What a link carries; two modalities never convert into each other
/// without a node the user placed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PortType {
    Audio { rate_hz: u32, channels: u8 },
    Text(Tongue),
    Events(EventKind),
}

impl PortType {
    /// Whether a port of type `self` takes what a port of type `have`
    /// makes: text by [`Tongue::accepts`], the rest when equal.
    pub fn accepts(&self, have: &PortType) -> bool {
        match (self, have) {
            (PortType::Text(want), PortType::Text(have)) => want.accepts(have),
            (want, have) => want == have,
        }
    }

    pub fn text(&self) -> Option<&Tongue> {
        match self {
            PortType::Text(tongue) => Some(tongue),
            PortType::Audio { .. } | PortType::Events(_) => None,
        }
    }
}

impl fmt::Display for PortType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PortType::Audio { rate_hz, channels } => write!(f, "audio {rate_hz} Hz x{channels}"),
            PortType::Text(tongue) => write!(f, "text {tongue}"),
            PortType::Events(kind) => write!(f, "events {kind:?}"),
        }
    }
}

/// What a node does: a registry entry, never stored with a graph.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeSpec {
    pub task: String,
    pub class: Class,
    /// The types its input accepts; empty for a source.
    pub inputs: Vec<PortType>,
    /// One set of output ports per variant. A node whose output is
    /// optional has an empty set and a used one.
    pub outputs: Vec<Vec<PortType>>,
    /// False for a catalog entry that must be downloaded first.
    pub installed: bool,
    pub latency_ms: u32,
    /// 0 to 1000; breaks ties.
    pub quality: u32,
}

impl NodeSpec {
    /// The output ports in use: the first variant that has ports when the
    /// node's output is connected, else the first that has none, else the
    /// first.
    pub fn outputs_when(&self, connected: bool) -> &[PortType] {
        let wanted = |v: &&Vec<PortType>| v.is_empty() != connected;
        self.outputs
            .iter()
            .find(wanted)
            .or_else(|| self.outputs.first())
            .map_or(&[], Vec::as_slice)
    }

    /// The one input of a node that has one.
    pub fn input(&self) -> Option<&PortType> {
        self.inputs.first()
    }

    /// The one output of a node that has one, when it is used.
    pub fn output(&self) -> Option<&PortType> {
        self.outputs_when(true).first()
    }
}

/// The node kinds that are not a text step: the audio source, the speech
/// model and the places the text ends up. Anything else names a task.
pub const SOURCE: &str = "source";
pub const SPEECH: &str = "speech";
pub const SINK_PREFIX: &str = "sink.";

/// Whether `spec` is one of the builtin kinds rather than a step's task.
pub fn is_builtin(spec: &str) -> bool {
    spec == SOURCE || spec == SPEECH || spec.starts_with(SINK_PREFIX)
}

/// A node as stored: its place in the graph and what it is set to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    /// Unique in its graph; never changes, so a link keeps its end.
    pub id: String,
    /// Names the [`NodeSpec`]: a task for a step, else a builtin.
    pub spec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
    #[serde(default = "yes")]
    pub on: bool,
}

fn yes() -> bool {
    true
}

impl Node {
    pub fn new(id: &str, spec: &str) -> Self {
        Self {
            id: id.to_owned(),
            spec: spec.to_owned(),
            params: BTreeMap::new(),
            on: true,
        }
    }
}

/// An output of one node feeding the input of another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub from: String,
    pub to: String,
}

/// Why nodes and links are not a graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invalid {
    DuplicateNode(String),
    UnknownNode(String),
    /// Two links into one input.
    FanIn(String),
    Cycle,
}

/// Nodes and links, valid: unique ids, links between known nodes, at most
/// one link into a node, no cycle. Fan-out is free.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topology {
    nodes: Vec<Node>,
    links: Vec<Link>,
    /// Indexes into `nodes`, every node after the one that feeds it.
    order: Vec<usize>,
    /// The node feeding each node.
    parent: Vec<Option<usize>>,
}

impl Topology {
    pub fn new(nodes: Vec<Node>, links: Vec<Link>) -> Result<Self, Invalid> {
        let mut index = BTreeMap::new();
        for (i, node) in nodes.iter().enumerate() {
            if index.insert(node.id.as_str(), i).is_some() {
                return Err(Invalid::DuplicateNode(node.id.clone()));
            }
        }
        let find = |id: &str| {
            index
                .get(id)
                .copied()
                .ok_or_else(|| Invalid::UnknownNode(id.to_owned()))
        };
        let mut parent = vec![None; nodes.len()];
        for link in &links {
            let (from, to) = (find(&link.from)?, find(&link.to)?);
            let slot = parent.get_mut(to).ok_or(Invalid::Cycle)?;
            if slot.replace(from).is_some() {
                return Err(Invalid::FanIn(link.to.clone()));
            }
        }
        let mut order = Vec::with_capacity(nodes.len());
        let mut placed = BTreeSet::new();
        while order.len() < nodes.len() {
            let before = order.len();
            for (i, p) in parent.iter().enumerate() {
                if !placed.contains(&i) && p.is_none_or(|p| placed.contains(&p)) {
                    placed.insert(i);
                    order.push(i);
                }
            }
            if order.len() == before {
                return Err(Invalid::Cycle);
            }
        }
        Ok(Self {
            nodes,
            links,
            order,
            parent,
        })
    }

    /// A line of nodes, each feeding the next.
    pub fn chain(nodes: Vec<Node>) -> Result<Self, Invalid> {
        let links = nodes
            .windows(2)
            .filter_map(|pair| match pair {
                [a, b] => Some(Link {
                    from: a.id.clone(),
                    to: b.id.clone(),
                }),
                _ => None,
            })
            .collect();
        Self::new(nodes, links)
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn links(&self) -> &[Link] {
        &self.links
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// The nodes, each after the one that feeds it.
    pub fn in_order(&self) -> impl Iterator<Item = &Node> {
        self.order.iter().filter_map(|&i| self.nodes.get(i))
    }

    /// The node feeding `id`.
    pub fn feeder(&self, id: &str) -> Option<&Node> {
        let i = self.nodes.iter().position(|n| n.id == id)?;
        self.nodes.get((*self.parent.get(i)?)?)
    }

    /// Whether any node takes `id`'s output.
    pub fn is_connected(&self, id: &str) -> bool {
        self.links.iter().any(|l| l.from == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(ids: &[&str]) -> Vec<Node> {
        ids.iter().map(|id| Node::new(id, "t")).collect()
    }

    fn link(from: &str, to: &str) -> Link {
        Link {
            from: from.into(),
            to: to.into(),
        }
    }

    fn text(tag: &str) -> PortType {
        PortType::Text(Tongue::parse(tag))
    }

    #[test]
    fn text_accepts_by_language_and_script_and_modalities_never_mix() {
        assert!(text("zh").accepts(&text("zh-Hans")));
        assert!(!text("zh-Hant").accepts(&text("zh")));
        assert!(!text("en").accepts(&text("fr")));
        let audio = PortType::Audio {
            rate_hz: 16_000,
            channels: 1,
        };
        assert!(audio.accepts(&audio.clone()));
        assert!(!audio.accepts(&PortType::Audio {
            rate_hz: 48_000,
            channels: 1
        }));
        assert!(!audio.accepts(&text("en")));
        assert!(!text("en").accepts(&audio));
        assert!(PortType::Events(EventKind::Skip).accepts(&PortType::Events(EventKind::Skip)));
        assert!(!PortType::Events(EventKind::Skip).accepts(&PortType::Events(EventKind::Stop)));
    }

    #[test]
    fn an_output_that_may_go_unused_picks_its_variant_by_the_wiring() {
        let speak = NodeSpec {
            task: "speak".into(),
            class: Class::Edit,
            inputs: vec![text("en")],
            outputs: vec![
                Vec::new(),
                vec![PortType::Audio {
                    rate_hz: 22_050,
                    channels: 1,
                }],
            ],
            installed: true,
            latency_ms: 0,
            quality: 0,
        };
        assert!(speak.outputs_when(false).is_empty());
        assert_eq!(speak.outputs_when(true).len(), 1);
        let only_text = NodeSpec {
            outputs: vec![vec![text("en")]],
            ..speak
        };
        assert_eq!(only_text.outputs_when(false), [text("en")]);
        assert_eq!(only_text.outputs_when(true), [text("en")]);
        assert_eq!(only_text.output(), Some(&text("en")));
        assert_eq!(only_text.input(), Some(&text("en")));
    }

    #[test]
    fn a_forest_lists_every_node_after_its_feeder() {
        let topology = Topology::new(
            nodes(&["c", "a", "b", "d"]),
            vec![link("a", "b"), link("b", "c"), link("b", "d")],
        )
        .unwrap();
        let order: Vec<_> = topology.in_order().map(|n| n.id.as_str()).collect();
        assert_eq!(order, ["a", "b", "d", "c"]);
        assert_eq!(topology.feeder("d").map(|n| n.id.as_str()), Some("b"));
        assert!(topology.feeder("a").is_none());
        assert!(topology.is_connected("b") && !topology.is_connected("d"));
    }

    #[test]
    fn a_graph_that_is_not_a_forest_is_refused_with_the_reason() {
        let bad = |ids: &[&str], links| Topology::new(nodes(ids), links).unwrap_err();
        assert_eq!(bad(&["a", "a"], vec![]), Invalid::DuplicateNode("a".into()));
        assert_eq!(
            bad(&["a"], vec![link("a", "x")]),
            Invalid::UnknownNode("x".into())
        );
        assert_eq!(
            bad(&["a", "b", "c"], vec![link("a", "c"), link("b", "c")]),
            Invalid::FanIn("c".into())
        );
        assert_eq!(
            bad(&["a", "b"], vec![link("a", "b"), link("b", "a")]),
            Invalid::Cycle
        );
        assert_eq!(bad(&["a"], vec![link("a", "a")]), Invalid::Cycle);
    }

    #[test]
    fn a_chain_links_each_node_to_the_next() {
        let chain = Topology::chain(nodes(&["a", "b", "c"])).unwrap();
        assert_eq!(chain.links(), [link("a", "b"), link("b", "c")]);
        assert!(Topology::chain(Vec::new()).unwrap().nodes().is_empty());
        assert_eq!(
            Topology::chain(nodes(&["a", "a"])),
            Err(Invalid::DuplicateNode("a".into()))
        );
    }
}
