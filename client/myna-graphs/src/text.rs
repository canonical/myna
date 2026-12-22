//! Text steps as providers declare them, and the solver that routes a
//! processing graph through what is installed.
//!
//! A step is a task (`text.cleanup`, `text.translate`, `text.script`) and
//! nothing here knows any by name: an implementation says which task it
//! serves, its [`Class`], and what text it takes and makes. The class alone
//! decides how a step is routed.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashSet};
use std::fmt;

use crate::text_wire::Capability;
use crate::topology::{self, Node, NodeSpec, PortType, Topology};

/// The snaps whose text models are used, until the store can be searched
/// for providers: any snap can declare a text role on the shared plug.
/// Widening it is a release.
pub const CURATED: [&str; 2] = ["myna-text", "myna-translation"];

/// What a model is run with: `language`, and `to` for one that changes it.
pub type Params = BTreeMap<String, String>;

/// What a step does to the text, which decides how it is routed and checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// The same language and script out as in.
    Edit,
    /// An edit that may also write digits and symbols for what was said.
    Format,
    /// Another language; a step of this class reaches its target through as
    /// many of its task's implementations as it takes.
    Translate,
    /// The same language in another script. The solver may insert one
    /// anywhere to give an implementation the script it takes.
    Transcode,
}

impl Class {
    pub fn parse(class: &str) -> Option<Self> {
        match class {
            "edit" => Some(Class::Edit),
            "format" => Some(Class::Format),
            "translate" => Some(Class::Translate),
            "transcode" => Some(Class::Transcode),
            _ => None,
        }
    }
}

/// The language a model declares when it takes text in any language.
pub const ANY_LANGUAGE: &str = "any";

/// A language and how it is written; no script matches any. The language
/// `*` expects text in any language: a step that declares `any`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tongue {
    pub language: String,
    pub script: Option<String>,
}

impl Tongue {
    /// `en`, `zh-Hant`, `zh-Hant-TW`: the language, then any script.
    pub fn parse(tag: &str) -> Self {
        let (language, script) = match tag.split_once(['-', '_']) {
            Some((language, script)) => (language, Some(script.replace('_', "-"))),
            None => (tag, None),
        };
        Self {
            language: language.to_ascii_lowercase(),
            script: script.filter(|s| !s.is_empty()),
        }
    }

    /// Text in a language nobody told us: only a step that takes any
    /// language reads it.
    pub fn unknown() -> Self {
        Self {
            language: "?".into(),
            script: None,
        }
    }

    /// Whether text of type `text` is acceptable where `self` is expected.
    pub fn accepts(&self, text: &Tongue) -> bool {
        (self.language == "*" || self.language == text.language)
            && (self.script.is_none() || self.script == text.script)
    }
}

impl fmt::Display for Tongue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.script {
            Some(script) => write!(f, "{}-{script}", self.language),
            None => f.write_str(&self.language),
        }
    }
}

/// The type of text dictated in `language`, for routing it through text
/// steps. Speech models write Chinese in whichever script they like, so its
/// script is `mixed` until something converts it.
pub fn dictated_in<S: AsRef<str>>(language: Option<&str>, names: &[S]) -> Tongue {
    let mut tongue = Tongue::parse(&myna_core::language::resolve_spoken(language, names));
    if ["zh", "yue", "cmn"].contains(&tongue.language.as_str()) && tongue.script.is_none() {
        tongue.script = Some("mixed".into());
    }
    tongue
}

/// One way to carry out a task: an installed model, a catalog entry, or a
/// converter built into the client.
#[derive(Clone, Debug, PartialEq)]
pub struct Implementation {
    pub task: String,
    pub class: Class,
    pub accepts: Tongue,
    /// For an edit, the same as `accepts`.
    pub produces: Tongue,
    /// False for a catalog entry that must be downloaded first.
    pub installed: bool,
    pub latency_ms: u32,
    /// 0 to 1000; breaks ties.
    pub quality: u32,
}

impl From<&Implementation> for NodeSpec {
    /// An implementation is a node with one text input and one text output.
    fn from(imp: &Implementation) -> Self {
        NodeSpec {
            task: imp.task.clone(),
            class: imp.class,
            inputs: vec![PortType::Text(imp.accepts.clone())],
            outputs: vec![vec![PortType::Text(imp.produces.clone())]],
            installed: imp.installed,
            latency_ms: imp.latency_ms,
            quality: imp.quality,
        }
    }
}

/// What a declared model does: one implementation per language it reads
/// and, for one that changes it, per language or script it writes, each
/// with the parameters that make the model do it. None for a class this
/// client does not know.
pub fn implementations(cap: &Capability) -> Option<Vec<(Implementation, Params)>> {
    let class = Class::parse(&cap.class)?;
    let covered = |key: &str| cap.covers.get(key).cloned().unwrap_or_default();
    let mut found = Vec::new();
    for declared in covered("language") {
        // A model that takes any language reads and writes whatever it is given.
        let language = if declared == ANY_LANGUAGE {
            "*".to_owned()
        } else {
            declared
        };
        let targets = match class {
            Class::Edit | Class::Format => vec![language.clone()],
            Class::Translate | Class::Transcode => covered("to"),
        };
        for to in targets {
            let mut params = Params::from([("language".to_owned(), language.clone())]);
            if matches!(class, Class::Translate | Class::Transcode) {
                params.insert("to".into(), to.clone());
            }
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "quality clamped to 0.0..=1.0 scaled by 1000 fits in u32"
            )]
            let quality = (cap.quality.unwrap_or(0.0).clamp(0.0, 1.0) * 1000.0) as u32;
            let implementation = Implementation {
                task: cap.task.clone(),
                class,
                accepts: Tongue::parse(&language),
                produces: Tongue::parse(&to),
                installed: cap.install.is_none(),
                latency_ms: cap.latency_ms.unwrap_or(0),
                quality,
            };
            found.push((implementation, params));
        }
    }
    Some(found)
}

/// A step of a graph as the solver needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub task: String,
    /// What a translate or transcode step must reach.
    pub to: Option<Tongue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hop {
    /// Index into the implementations given to [`solve`].
    pub implementation: usize,
    /// Another task's converter, added so the step's own can run.
    pub inserted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Runs through `hops`, leaving text of type `produces`; `installed` is
    /// false while one of them must be downloaded first.
    Runs {
        hops: Vec<Hop>,
        produces: Tongue,
        installed: bool,
    },
    /// Leaves the text as it is.
    Skipped(Skip),
}

/// Why a step leaves the text as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Nothing installed or in a catalog does the task.
    Unknown,
    /// The text is already what the step makes.
    Already,
    /// Nothing reaches the step's target, or the text is in a language no
    /// implementation of the task takes.
    Unreachable,
    /// A script converter on text in another language, which has no script
    /// for it to change: the language it converts.
    OtherLanguage(String),
}

/// Downloads, model hops, converter hops, latency, lost quality, hops. The
/// converters rank above the measurements so a model that writes the wanted
/// script itself beats a model plus a converter.
type Cost = [u32; 6];

fn cost(spec: &NodeSpec) -> Cost {
    let converter = spec.class == Class::Transcode;
    [
        u32::from(!spec.installed),
        u32::from(!converter),
        u32::from(converter),
        spec.latency_ms,
        1000u32.saturating_sub(spec.quality),
        1,
    ]
}

fn add(a: Cost, b: Cost) -> Cost {
    std::array::from_fn(|i| a.get(i).copied().unwrap_or(0) + b.get(i).copied().unwrap_or(0))
}

/// The cheapest run of `usable` nodes from a link of type `start` to a
/// type `goal` takes, and the type it ends on.
fn reach(
    specs: &[NodeSpec],
    start: &PortType,
    usable: impl Fn(&NodeSpec) -> bool,
    goal: impl Fn(&PortType) -> bool,
) -> Option<(Cost, Vec<usize>, PortType)> {
    let mut heap = BinaryHeap::from([Reverse(([0; 6], start.clone(), Vec::new()))]);
    let mut seen = HashSet::new();
    while let Some(Reverse((c, at, path))) = heap.pop() {
        if goal(&at) {
            return Some((c, path, at));
        }
        if !seen.insert(at.clone()) {
            continue;
        }
        for (i, spec) in specs.iter().enumerate() {
            let Some(made) = spec.output() else { continue };
            if usable(spec) && spec.input().is_some_and(|input| input.accepts(&at)) && *made != at {
                let next = [path.as_slice(), &[i]].concat();
                heap.push(Reverse((add(c, cost(spec)), made.clone(), next)));
            }
        }
    }
    None
}

fn language_of(spec: &NodeSpec) -> Option<&String> {
    spec.input().and_then(PortType::text).map(|t| &t.language)
}

fn route(specs: &[NodeSpec], step: &Step, at: &Tongue) -> Outcome {
    let own = |spec: &NodeSpec| spec.task == step.task;
    let Some(class) = specs.iter().find(|spec| own(spec)).map(|spec| spec.class) else {
        return Outcome::Skipped(Skip::Unknown);
    };
    if class == Class::Transcode {
        let mut own_languages = specs
            .iter()
            .filter(|spec| own(spec))
            .filter_map(language_of);
        if !own_languages
            .clone()
            .any(|language| *language == at.language)
        {
            if let Some(language) = own_languages.next() {
                return Outcome::Skipped(Skip::OtherLanguage(language.clone()));
            }
        }
    }
    let converter = |spec: &NodeSpec| spec.class == Class::Transcode;
    let here = PortType::Text(at.clone());
    let found = match (class, &step.to) {
        (Class::Edit | Class::Format, _) => specs
            .iter()
            .enumerate()
            .filter(|(_, spec)| own(spec))
            .filter_map(|(i, edit)| {
                let wants = edit.input()?;
                let (c, path, end) = reach(specs, &here, converter, |t| wants.accepts(t))?;
                Some((add(c, cost(edit)), [path, vec![i]].concat(), end))
            })
            .min_by_key(|(c, ..)| *c),
        (_, Some(to)) if to.accepts(at) => return Outcome::Skipped(Skip::Already),
        (_, Some(to)) => {
            let to = PortType::Text(to.clone());
            reach(
                specs,
                &here,
                |spec| own(spec) || converter(spec),
                |t| to.accepts(t),
            )
        }
        (_, None) => None,
    };
    let Some((_, path, produces)) = found else {
        return Outcome::Skipped(Skip::Unreachable);
    };
    let Some(produces) = produces.text().cloned() else {
        return Outcome::Skipped(Skip::Unreachable);
    };
    Outcome::Runs {
        installed: path
            .iter()
            .all(|&i| specs.get(i).is_some_and(|spec| spec.installed)),
        hops: path
            .into_iter()
            .map(|i| Hop {
                implementation: i,
                inserted: specs.get(i).is_some_and(|spec| !own(spec)),
            })
            .collect(),
        produces,
    }
}

/// How each step node of `topology` runs on text of type `input`, by node
/// id. A node feeds the type its feeder leaves to its own steps and to
/// every node it feeds, so a branch never sees another's changes. `step_of`
/// says which nodes are steps; a node that is not, or that is off, leaves
/// the text as it is and has no outcome.
pub fn solve_topology(
    topology: &Topology,
    input: &Tongue,
    impls: &[Implementation],
    step_of: impl Fn(&Node) -> Option<Step>,
) -> BTreeMap<String, Outcome> {
    let specs: Vec<NodeSpec> = impls.iter().map(NodeSpec::from).collect();
    let mut leaves: BTreeMap<&str, Tongue> = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    for node in topology.in_order() {
        let at = topology
            .feeder(&node.id)
            .and_then(|feeder| leaves.get(feeder.id.as_str()))
            .unwrap_or(input)
            .clone();
        let step = node.on.then(|| step_of(node)).flatten();
        let leaving = match step.map(|step| route(&specs, &step, &at)) {
            Some(Outcome::Runs {
                hops,
                produces,
                installed,
            }) => {
                outcomes.insert(
                    node.id.clone(),
                    Outcome::Runs {
                        hops,
                        produces: produces.clone(),
                        installed,
                    },
                );
                produces
            }
            Some(skipped) => {
                outcomes.insert(node.id.clone(), skipped);
                at
            }
            None => at,
        };
        leaves.insert(node.id.as_str(), leaving);
    }
    outcomes
}

/// The text steps of a stored topology: every node that is not a builtin
/// kind, its `to` parameter the target of a translate or transcode.
pub fn step_of_node(node: &Node) -> Option<Step> {
    (!topology::is_builtin(&node.spec)).then(|| Step {
        task: node.spec.clone(),
        to: node.params.get("to").map(|to| Tongue::parse(to)),
    })
}

/// How each step of `graph` runs on text of type `input`, in order. A
/// skipped step leaves the type as it was.
pub fn solve(graph: &[Step], input: &Tongue, impls: &[Implementation]) -> Vec<Outcome> {
    let nodes = (0..graph.len())
        .map(|i| Node::new(&i.to_string(), "step"))
        .collect();
    let Ok(line) = Topology::chain(nodes) else {
        return Vec::new();
    };
    let step_of = |node: &Node| {
        node.id
            .parse::<usize>()
            .ok()
            .and_then(|i| graph.get(i))
            .cloned()
    };
    let mut outcomes = solve_topology(&line, input, impls, step_of);
    (0..graph.len())
        .filter_map(|i| outcomes.remove(&i.to_string()))
        .collect()
}

/// The type of the text after `graph` ran on text of type `input`: a step
/// that runs leaves its own type, a skipped one leaves the text as it was.
pub fn output(graph: &[Step], input: &Tongue, impls: &[Implementation]) -> Tongue {
    solve(graph, input, impls)
        .into_iter()
        .fold(input.clone(), |at, outcome| match outcome {
            Outcome::Runs { produces, .. } => produces,
            Outcome::Skipped(_) => at,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imp(task: &str, class: Class, accepts: &str, produces: &str) -> Implementation {
        Implementation {
            task: task.into(),
            class,
            accepts: Tongue::parse(accepts),
            produces: Tongue::parse(produces),
            installed: true,
            latency_ms: 10,
            quality: 500,
        }
    }

    fn tidy(language: &str) -> Implementation {
        imp("text.cleanup", Class::Edit, language, language)
    }

    fn pair(from: &str, to: &str) -> Implementation {
        imp("text.translate", Class::Translate, from, to)
    }

    fn opencc(to: &str) -> Implementation {
        imp("text.script", Class::Transcode, "zh", to)
    }

    fn step(task: &str, to: Option<&str>) -> Step {
        Step {
            task: task.into(),
            to: to.map(Tongue::parse),
        }
    }

    #[test]
    fn the_output_follows_translation_and_ignores_skipped_steps() {
        let impls = [tidy("en"), pair("en", "fr")];
        let en = Tongue::parse("en");
        let graph = [
            step("text.cleanup", None),
            step("text.translate", Some("fr")),
        ];
        assert_eq!(output(&graph, &en, &impls), Tongue::parse("fr"));
        assert_eq!(output(&graph[..1], &en, &impls), en);
        assert_eq!(output(&graph, &en, &impls[..1]), en);
        assert_eq!(output(&[], &en, &impls), en);
    }

    fn tasks(outcome: &Outcome, impls: &[Implementation]) -> Vec<String> {
        match outcome {
            Outcome::Runs { hops, .. } => hops
                .iter()
                .map(|h| {
                    let imp = &impls[h.implementation];
                    format!("{}>{}", imp.accepts, imp.produces)
                })
                .collect(),
            Outcome::Skipped(why) => vec![format!("{why:?}")],
        }
    }

    fn cap(task: &str, class: &str, covers: &[(&str, &[&str])]) -> Capability {
        Capability {
            id: "m".into(),
            task: task.into(),
            class: class.into(),
            covers: covers
                .iter()
                .map(|(k, v)| ((*k).into(), v.iter().map(|s| (*s).into()).collect()))
                .collect(),
            latency_ms: Some(5),
            quality: Some(0.9),
            ..Default::default()
        }
    }

    #[test]
    fn a_model_is_one_implementation_per_language_and_target() {
        let shown = |cap: &Capability| -> Vec<String> {
            let found = implementations(cap).unwrap();
            let shown = found.iter().map(|(i, params)| {
                let to = params
                    .get("to")
                    .map_or(String::new(), |to| format!(" to={to}"));
                format!("{}>{} {}{to}", i.accepts, i.produces, i.installed)
            });
            shown.collect()
        };
        let tidy = cap("text.cleanup", "edit", &[("language", &["en", "fr"])]);
        assert_eq!(shown(&tidy), ["en>en true", "fr>fr true"]);
        assert_eq!(implementations(&tidy).unwrap()[0].0.quality, 900);
        let script = cap(
            "text.script",
            "transcode",
            &[("language", &["zh"]), ("to", &["zh-Hans", "zh-Hant"])],
        );
        assert_eq!(
            shown(&script),
            ["zh>zh-Hans true to=zh-Hans", "zh>zh-Hant true to=zh-Hant"]
        );
        let to_install = Capability {
            install: Some("model-x".into()),
            ..cap("text.cleanup", "edit", &[("language", &["de"])])
        };
        assert_eq!(shown(&to_install), ["de>de false"]);
        assert_eq!(
            implementations(&cap("text.shout", "rewrite", &[("language", &["en"])])),
            None
        );
    }

    #[test]
    fn tags_parse_into_language_and_script() {
        assert_eq!(
            Tongue::parse("zh-Hant-TW").script.as_deref(),
            Some("Hant-TW")
        );
        assert_eq!(Tongue::parse("EN").to_string(), "en");
        assert_eq!(Tongue::parse("zh_Hans").to_string(), "zh-Hans");
        assert!(Tongue::parse("zh").accepts(&Tongue::parse("zh-Hans")));
        assert!(!Tongue::parse("zh-Hant").accepts(&Tongue::parse("zh")));
    }

    #[test]
    fn an_edit_runs_on_the_language_its_model_takes() {
        let impls = [tidy("en")];
        let plan = solve(&[step("text.cleanup", None)], &Tongue::parse("en"), &impls);
        assert_eq!(tasks(&plan[0], &impls), ["en>en"]);
        let plan = solve(&[step("text.cleanup", None)], &Tongue::parse("fr"), &impls);
        assert_eq!(plan[0], Outcome::Skipped(Skip::Unreachable));
    }

    #[test]
    fn spanish_speech_keeps_english_steps_off_it_unless_a_step_takes_any_language() {
        let spanish = Tongue::parse("es");
        let english = [tidy("en")];
        let plan = solve(&[step("text.cleanup", None)], &spanish, &english);
        assert_eq!(plan[0], Outcome::Skipped(Skip::Unreachable));
        let plan = solve(
            &[step("text.cleanup", None)],
            &Tongue::parse("en"),
            &english,
        );
        assert!(matches!(plan[0], Outcome::Runs { .. }));

        let any = cap("text.cleanup", "edit", &[("language", &["any"])]);
        let (imp, params) = implementations(&any).unwrap().remove(0);
        assert_eq!(params["language"], "*");
        for language in ["es", "en", "zh-mixed"] {
            let plan = solve(
                &[step("text.cleanup", None)],
                &Tongue::parse(language),
                std::slice::from_ref(&imp),
            );
            let Outcome::Runs { produces, .. } = &plan[0] else {
                panic!("{language}: {plan:?}");
            };
            assert_eq!(
                produces,
                &Tongue::parse(language),
                "text keeps its language"
            );
        }
    }

    #[test]
    fn a_task_nothing_declares_is_unknown() {
        let plan = solve(
            &[step("text.shout", None)],
            &Tongue::parse("en"),
            &[tidy("en")],
        );
        assert_eq!(plan[0], Outcome::Skipped(Skip::Unknown));
    }

    #[test]
    fn a_translation_pivots_and_the_next_step_reads_its_output() {
        let impls = [pair("de", "en"), pair("en", "fr"), tidy("fr")];
        let graph = [
            step("text.translate", Some("fr")),
            step("text.cleanup", None),
        ];
        let plan = solve(&graph, &Tongue::parse("de"), &impls);
        assert_eq!(tasks(&plan[0], &impls), ["de>en", "en>fr"]);
        assert_eq!(tasks(&plan[1], &impls), ["fr>fr"]);
        let plan = solve(&graph[..1], &Tongue::parse("fr"), &impls);
        assert_eq!(plan[0], Outcome::Skipped(Skip::Already));
    }

    #[test]
    fn a_converter_is_inserted_for_a_model_that_takes_one_script() {
        let impls = [opencc("zh-Hans"), opencc("zh-Hant"), pair("zh-Hant", "en")];
        let plan = solve(
            &[step("text.translate", Some("en"))],
            &Tongue::parse("zh-mixed"),
            &impls,
        );
        assert_eq!(tasks(&plan[0], &impls), ["zh>zh-Hant", "zh-Hant>en"]);
        let Outcome::Runs { hops, .. } = &plan[0] else {
            panic!()
        };
        assert!(hops[0].inserted && !hops[1].inserted);
    }

    #[test]
    fn a_transcode_step_applies_only_to_its_language() {
        let impls = [opencc("zh-Hant-TW")];
        let graph = [step("text.script", Some("zh-Hant-TW"))];
        let plan = solve(&graph, &Tongue::parse("zh-mixed"), &impls);
        assert_eq!(tasks(&plan[0], &impls), ["zh>zh-Hant-TW"]);
        let plan = solve(&graph, &Tongue::parse("en"), &impls);
        assert_eq!(plan[0], Outcome::Skipped(Skip::OtherLanguage("zh".into())));
    }

    #[test]
    fn installed_beats_downloaded_and_a_direct_model_beats_a_converter() {
        let mut slow = pair("en", "fr");
        slow.latency_ms = 900;
        let mut fast = pair("en", "fr");
        fast.installed = false;
        let impls = [fast, slow];
        let plan = solve(
            &[step("text.translate", Some("fr"))],
            &Tongue::parse("en"),
            &impls,
        );
        let Outcome::Runs {
            hops, installed, ..
        } = &plan[0]
        else {
            panic!()
        };
        assert_eq!((hops[0].implementation, *installed), (1, true));

        let impls = [opencc("zh-Hans"), pair("en", "zh"), pair("en", "zh-Hans")];
        let plan = solve(
            &[step("text.translate", Some("zh-Hans"))],
            &Tongue::parse("en"),
            &impls,
        );
        assert_eq!(tasks(&plan[0], &impls), ["en>zh-Hans"]);
    }

    fn node(id: &str, task: &str, to: Option<&str>) -> Node {
        let mut node = Node::new(id, task);
        if let Some(to) = to {
            node.params.insert("to".into(), to.into());
        }
        node
    }

    #[test]
    fn each_branch_of_a_fan_out_starts_from_the_text_its_feeder_left() {
        let impls = [tidy("en"), tidy("fr"), pair("en", "fr")];
        let link = |from: &str, to: &str| topology::Link {
            from: from.into(),
            to: to.into(),
        };
        let topology = Topology::new(
            vec![
                node("speech", topology::SPEECH, None),
                node("tidy", "text.cleanup", None),
                node("type", "sink.type", None),
                node("say", "text.translate", Some("fr")),
                node("clean-fr", "text.cleanup", None),
            ],
            vec![
                link("speech", "tidy"),
                link("tidy", "type"),
                link("tidy", "say"),
                link("say", "clean-fr"),
            ],
        )
        .unwrap();
        let plan = solve_topology(&topology, &Tongue::parse("en"), &impls, step_of_node);
        assert_eq!(plan.keys().collect::<Vec<_>>(), ["clean-fr", "say", "tidy"]);
        assert_eq!(tasks(&plan["tidy"], &impls), ["en>en"]);
        assert_eq!(tasks(&plan["say"], &impls), ["en>fr"]);
        assert_eq!(tasks(&plan["clean-fr"], &impls), ["fr>fr"]);
    }

    #[test]
    fn a_node_that_is_off_leaves_the_text_and_has_no_outcome() {
        let impls = [tidy("en"), pair("en", "fr"), tidy("fr")];
        let mut off = node("a", "text.translate", Some("fr"));
        off.on = false;
        let topology = Topology::chain(vec![off, node("b", "text.cleanup", None)]).unwrap();
        let plan = solve_topology(&topology, &Tongue::parse("en"), &impls, step_of_node);
        assert_eq!(plan.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(tasks(&plan["b"], &impls), ["en>en"]);
    }

    #[test]
    fn dictated_chinese_is_of_mixed_script_and_unset_is_english() {
        assert_eq!(dictated_in(Some("zh"), &["C"]).to_string(), "zh-mixed");
        assert_eq!(dictated_in(Some("zh-Hant"), &["C"]).to_string(), "zh-Hant");
        assert_eq!(dictated_in(None, &["C"]).to_string(), "en");
    }

    #[test]
    fn dictated_in_falls_back_to_desktop_locale_and_stored_beats_desktop() {
        for (names, tongue) in [
            (&["fr_FR.UTF-8", "fr_FR", "fr", "C"][..], "fr"),
            (&["fa_IR.UTF-8", "fa_IR", "fa", "C"][..], "fa"),
            (&["zh_CN.UTF-8", "zh_CN", "zh", "C"][..], "zh-mixed"),
            (&["en_GB.UTF-8", "en_GB", "en", "C"][..], "en"),
        ] {
            assert_eq!(dictated_in(None, names).to_string(), tongue);
        }
        let fr = &["fr_FR.UTF-8", "fr_FR", "fr", "C"];
        assert_eq!(dictated_in(Some("zh"), fr).to_string(), "zh-mixed");
        assert_eq!(dictated_in(Some("en"), fr).to_string(), "en");
    }
}
