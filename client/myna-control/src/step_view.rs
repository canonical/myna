//! What Settings shows of a setup, GTK-free: each step's label,
//! the text it reads and whether it runs, needs a download or cannot run,
//! from what the daemon's providers declare (`text_models`) through the
//! daemon's own solver. Nothing here knows a step by name.

use std::collections::BTreeSet;

use myna_graphs::graphs::{Graph, GraphStep};
use myna_graphs::text::{self, Implementation, Outcome, Skip, Step, Tongue};
use myna_graphs::text_wire::{Served, Task};

/// Every model the providers serve or could serve, routed as the daemon
/// routes them.
#[derive(Debug, Default)]
pub struct World {
    implementations: Vec<Implementation>,
    /// Who serves `implementations[i]`: its provider, and the component to
    /// install first, if any.
    owners: Vec<(String, Option<String>)>,
    tasks: Vec<Task>,
}

impl World {
    pub fn new(served: &[Served]) -> Self {
        let mut world = Self::default();
        for provider in served {
            for cap in &provider.models {
                for (implementation, _) in text::implementations(cap).unwrap_or_default() {
                    world.implementations.push(implementation);
                    world
                        .owners
                        .push((provider.provider.clone(), cap.install.clone()));
                }
            }
            for task in &provider.tasks {
                if !world.tasks.iter().any(|known| known.task == task.task) {
                    world.tasks.push(task.clone());
                }
            }
        }
        world
    }

    /// The tasks a step can be added for: those some provider declares.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// What a provider declares of `task`.
    pub fn task(&self, task: &str) -> Option<&Task> {
        self.tasks.iter().find(|known| known.task == task)
    }

    /// `task`'s label in the user's language, or the task itself when no
    /// provider names it.
    pub fn label(&self, task: &str) -> String {
        self.tasks
            .iter()
            .find(|known| known.task == task)
            .map_or_else(|| task.to_owned(), |known| gettextrs::gettext(&known.label))
    }

    /// What `task` can make, for its `to` choice: empty for an edit.
    pub fn targets(&self, task: &str) -> Vec<String> {
        let targets: BTreeSet<String> = self
            .implementations
            .iter()
            .filter(|i| i.task == task)
            .filter(|i| matches!(i.class, text::Class::Translate | text::Class::Transcode))
            .map(|i| i.produces.to_string())
            .collect();
        targets.into_iter().collect()
    }
}

/// A component a step needs installed.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Component {
    pub provider: String,
    pub component: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Switched off in the graph.
    Off,
    Ready,
    /// Runs once these are installed.
    Needs(Vec<Component>),
    /// The text already is what the step makes.
    Already,
    /// No provider declares the task.
    Unknown,
    /// Nothing reaches the step's target from the text it reads.
    Unavailable,
    /// A script converter on text in another language: the language it
    /// converts. Nothing to do, and nothing to ask for.
    OtherLanguage(String),
}

/// One step as the editor shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub state: State,
    /// The text the step reads, deduced from those before it.
    pub reads: Tongue,
    /// The providers the step's route runs through.
    pub providers: BTreeSet<String>,
    /// `reads` is one of several the speech model may report, so what the
    /// step reads is what is heard.
    pub heard: bool,
    /// The one language the step's own implementation reads, when it is not
    /// every language.
    pub for_language: Option<String>,
}

/// What the text a graph's steps read is in: one language, or any the
/// speech model may report (captions route each utterance on the language
/// heard).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hearing {
    first: Tongue,
    rest: Vec<Tongue>,
    heard: bool,
    /// The speech model marks the edges of a spoken command.
    marks_commands: bool,
}

impl Hearing {
    /// Whichever of `tongues` the speech model reports; the ones no
    /// provider's model reads are left out, since no step can run on them.
    pub fn heard(tongues: Vec<Tongue>, world: &World) -> Self {
        let read = |t: &Tongue| {
            t.language == "en"
                || world
                    .implementations
                    .iter()
                    .any(|i| i.accepts.language == t.language)
        };
        let mut kept: Vec<Tongue> = tongues.iter().filter(|t| read(t)).cloned().collect();
        if kept.is_empty() {
            kept = tongues.into_iter().take(1).collect();
        }
        let mut iter = kept.into_iter();
        let first = iter
            .next()
            .unwrap_or_else(|| myna_settings::language::dictated(None));
        let rest: Vec<Tongue> = iter.collect();
        Self {
            heard: !rest.is_empty(),
            first,
            rest,
            marks_commands: true,
        }
    }

    /// The tag of the first language, to name where one is needed.
    pub fn first(&self) -> &Tongue {
        &self.first
    }

    fn iter(&self) -> impl Iterator<Item = &Tongue> {
        std::iter::once(&self.first).chain(&self.rest)
    }

    pub fn is_heard(&self) -> bool {
        self.heard
    }

    /// Whether the speech model marks the edges of a spoken command, as
    /// the steps of the `commands` category need.
    pub fn marks_commands(&self) -> bool {
        self.marks_commands
    }
}

impl From<&Tongue> for Hearing {
    fn from(tongue: &Tongue) -> Self {
        Self {
            first: tongue.clone(),
            rest: Vec::new(),
            heard: false,
            marks_commands: true,
        }
    }
}

impl From<&Hearing> for Hearing {
    fn from(hearing: &Hearing) -> Self {
        hearing.clone()
    }
}

/// What a setup's steps read: for a captions setup whose model reports the
/// language it hears and that has no language of its own, whatever that
/// model may report; else the one language dictated. `own` is the setup's
/// language, `setting` the spoken-language setting, `provider` the speech model.
pub fn hearing(
    kind: myna_graphs::graphs::Kind,
    provider: Option<&str>,
    own: Option<&str>,
    setting: Option<&str>,
    world: &World,
) -> Hearing {
    let family = provider.and_then(myna_core::language::ModelFamily::from_id);
    let marks_commands = family.is_none_or(|family| family.marks_spoken_commands);
    Hearing {
        marks_commands,
        ..heard_by(kind, family, own, setting, world)
    }
}

fn heard_by(
    kind: myna_graphs::graphs::Kind,
    family: Option<myna_core::language::ModelFamily>,
    own: Option<&str>,
    setting: Option<&str>,
    world: &World,
) -> Hearing {
    let fixed =
        |language: Option<&str>| Hearing::from(&myna_settings::language::dictated(language));
    if kind != myna_graphs::graphs::Kind::Captions {
        return fixed(setting);
    }
    if own.is_some() {
        return fixed(own);
    }
    let Some(family) = family else {
        return fixed(setting);
    };
    let languages = family.languages();
    if family.takes_spoken_language && setting.is_some() {
        return fixed(setting);
    }
    if languages.len() < 2 {
        return fixed(languages.first().copied().or(setting));
    }
    let tongues = languages
        .iter()
        .map(|l| myna_settings::language::dictated(Some(l)))
        .collect();
    Hearing::heard(tongues, world)
}

/// How well a step stands: lower is better.
fn standing(state: &State) -> u8 {
    match state {
        State::Ready => 0,
        State::Needs(_) => 1,
        State::Already => 2,
        State::OtherLanguage(_) => 3,
        State::Unknown => 4,
        State::Unavailable => 5,
        State::Off => 6,
    }
}

/// Each step of `graph`, in order, on text dictated as `dictated`. A step
/// that needs a download is read as if installed, so the steps after it
/// show what the graph does once it is.
pub fn lines(graph: &Graph, dictated: impl Into<Hearing>, world: &World) -> Vec<Line> {
    let hearing: Hearing = dictated.into();
    let mut on_each = hearing.iter().map(|tongue| lines_on(graph, tongue, world));
    let mut best = on_each.next().unwrap_or_default();
    for other in on_each {
        for (kept, line) in best.iter_mut().zip(other) {
            if standing(&line.state) < standing(&kept.state) {
                *kept = line;
            }
        }
    }
    for line in &mut best {
        line.heard = hearing.heard;
    }
    best
}

/// `lines` for text dictated as `dictated`.
fn lines_on(graph: &Graph, dictated: &Tongue, world: &World) -> Vec<Line> {
    let on: Vec<Step> = graph
        .steps
        .iter()
        .filter(|step| step.on)
        .map(|step| Step {
            task: step.task.clone(),
            to: step.params.get("to").map(|to| Tongue::parse(to)),
        })
        .collect();
    let mut outcomes = text::solve(&on, dictated, &world.implementations).into_iter();
    let mut reads = dictated.clone();
    graph
        .steps
        .iter()
        .map(|step| {
            let here = reads.clone();
            if !step.on {
                let providers = BTreeSet::new();
                return Line {
                    state: State::Off,
                    reads: here,
                    providers,
                    heard: false,
                    for_language: None,
                };
            }
            let mut for_language = None;
            let (state, providers) = match outcomes.next() {
                Some(Outcome::Runs { hops, produces, .. }) => {
                    reads = produces;
                    for_language = hops
                        .iter()
                        .filter(|hop| !hop.inserted)
                        .filter_map(|hop| world.implementations.get(hop.implementation))
                        .map(|i| i.accepts.language.clone())
                        .find(|language| language != "*");
                    let owners = hops
                        .iter()
                        .filter_map(|hop| world.owners.get(hop.implementation));
                    let providers = owners
                        .clone()
                        .map(|(provider, _)| provider.clone())
                        .collect();
                    let needs: BTreeSet<Component> = owners
                        .filter_map(|(provider, install)| {
                            let component = install.clone()?;
                            Some(Component {
                                provider: provider.clone(),
                                component,
                            })
                        })
                        .collect();
                    let state = if needs.is_empty() {
                        State::Ready
                    } else {
                        State::Needs(needs.into_iter().collect())
                    };
                    (state, providers)
                }
                Some(Outcome::Skipped(Skip::Already)) => (State::Already, BTreeSet::new()),
                Some(Outcome::Skipped(Skip::Unknown)) => (State::Unknown, BTreeSet::new()),
                Some(Outcome::Skipped(Skip::OtherLanguage(language))) => {
                    (State::OtherLanguage(language), BTreeSet::new())
                }
                Some(Outcome::Skipped(Skip::Unreachable)) | None => {
                    (State::Unavailable, BTreeSet::new())
                }
            };
            Line {
                state,
                reads: here,
                providers,
                heard: false,
                for_language,
            }
        })
        .collect()
}

/// Whether some step is switched on and none that is can run: the states
/// of the steps switched on, in any order.
pub fn idle<'a>(on: impl IntoIterator<Item = &'a State>) -> bool {
    let mut any = false;
    for state in on {
        if !matches!(state, State::Unavailable) {
            return false;
        }
        any = true;
    }
    any
}

/// Whether a step in this state changes the text, now or after a download.
fn useful(state: &State) -> bool {
    matches!(state, State::Ready | State::Needs(_))
}

/// A step as Add Step lists it: every task is, addable or not, so what it
/// does can always be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub task: Task,
    pub add: Result<Placement, Blocked>,
}

/// Why a step cannot be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// The graph has it, and another would add nothing.
    InGraph,
    /// Nowhere in the graph would it change the text.
    NoEffect,
}

/// How an addable step goes in: it would change what the graph types.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// The step as it would be added, with its first target.
    pub step: GraphStep,
    /// Where in the graph it goes.
    pub at: usize,
    /// How it would stand there.
    pub line: Line,
}

/// Targets users most often want, tried after the desktop's own language.
const COMMON: [&str; 5] = ["es", "fr", "de", "zh-Hans", "en"];

/// `step` as it would stand put into `graph` at `at`, if it changes the
/// text there and every step that changes it now (`before`) still does so
/// the same way.
fn placed(
    graph: &Graph,
    before: &[Line],
    step: &GraphStep,
    at: usize,
    dictated: &Hearing,
    world: &World,
) -> Option<Line> {
    let mut longer = graph.clone();
    longer.steps.insert(at, step.clone());
    let mut after = lines(&longer, dictated, world);
    let line = after.remove(at);
    let kept = before
        .iter()
        .zip(&after)
        .all(|(b, a)| !useful(&b.state) || a.state == b.state);
    (useful(&line.state) && kept).then_some(line)
}

/// Every task, in the providers' order, but the spoken commands a speech
/// model that marks none would never fire. A step that would change `graph`'s
/// text somewhere in it comes placed as late as it can go and with the
/// target to start from: one already installed, else the desktop's
/// `language`, else a common one.
pub fn offers(
    graph: &Graph,
    dictated: impl Into<Hearing>,
    world: &World,
    language: &str,
) -> Vec<Offer> {
    let dictated: Hearing = dictated.into();
    let dictated = &dictated;
    let rank = |target: &str| {
        let tongue = Tongue::parse(target).language;
        if tongue == language {
            return 0;
        }
        let common = COMMON.iter().position(|c| *c == target);
        common.map_or(COMMON.len() + 1, |at| at + 1)
    };
    let before = lines(graph, dictated, world);
    let offer = |task: &Task| {
        let mut targets = world.targets(&task.task);
        targets.sort_by_key(|t| rank(t));
        let plain = GraphStep::new(&task.task);
        let in_graph = graph.steps.iter().any(|s| s.task == task.task);
        // An edit in the graph, on or off, has nothing left to add.
        let done = in_graph && targets.is_empty();
        let candidates = if targets.is_empty() {
            vec![plain]
        } else {
            let with = |to: &String| plain.clone().with("to", to);
            targets.iter().map(with).collect()
        };
        let mut places: Vec<usize> = (0..=graph.steps.len()).collect();
        if task.category != COMMANDS {
            places.reverse();
        }
        let place = places.into_iter().filter(|_| !done).find_map(|at| {
            let here = candidates.iter().filter_map(|step| {
                let line = placed(graph, &before, step, at, dictated, world)?;
                Some(Placement {
                    step: step.clone(),
                    at,
                    line,
                })
            });
            here.min_by_key(|place| place.line.state != State::Ready)
        });
        let blocked = if in_graph {
            Blocked::InGraph
        } else {
            Blocked::NoEffect
        };
        Offer {
            task: task.clone(),
            add: place.ok_or(blocked),
        }
    };
    world
        .tasks()
        .iter()
        .filter(|task| dictated.marks_commands() || !task.needs_marked_commands)
        .map(offer)
        .collect()
}

/// The targets that would make step `index` of `graph` change its text
/// where it stands.
pub fn targets_at(
    graph: &Graph,
    index: usize,
    dictated: impl Into<Hearing>,
    world: &World,
) -> Vec<String> {
    let dictated: Hearing = dictated.into();
    let dictated = &dictated;
    let Some(step) = graph.steps.get(index) else {
        return Vec::new();
    };
    let mut targets = world.targets(&step.task);
    targets.retain(|to| {
        let mut changed = graph.clone();
        let Some(target_step) = changed.steps.get_mut(index) else {
            return false;
        };
        target_step.on = true;
        target_step.params.insert("to".into(), to.clone());
        lines(&changed, dictated, world)
            .get(index)
            .is_some_and(|line| useful(&line.state))
    });
    targets
}

/// The heading whose steps act on what was said, so they go first: a
/// tidy before them would take "new line new line" for a stutter.
const COMMANDS: &str = "commands";

/// The headings steps are offered under, in order. Providers pick one by
/// its key; anything else is listed under the last.
pub const CATEGORIES: [&str; 7] = [
    "cleanup",
    "formatting",
    "commands",
    "language",
    "rewrite",
    "vocabulary",
    "",
];

pub fn category_title(category: &str) -> String {
    match category {
        "cleanup" => gettextrs::gettext("Clean Up"),
        "formatting" => gettextrs::gettext("Formatting"),
        "commands" => gettextrs::gettext("Spoken Commands"),
        "language" => gettextrs::gettext("Language"),
        "rewrite" => gettextrs::gettext("Rewriting"),
        "vocabulary" => gettextrs::gettext("Vocabulary"),
        _ => gettextrs::gettext("Other"),
    }
}

/// `offers` under their headings, in [`CATEGORIES`]' order and within one
/// those that need no download first and those that cannot be added last;
/// empty headings are left out.
pub fn grouped(offers: &[Offer]) -> Vec<(&'static str, Vec<&Offer>)> {
    let key = |offer: &Offer| {
        let known = CATEGORIES.iter().find(|c| **c == offer.task.category);
        *known.unwrap_or(&"")
    };
    CATEGORIES
        .iter()
        .filter_map(|&category| {
            let mut under: Vec<&Offer> = offers.iter().filter(|o| key(o) == category).collect();
            under.sort_by_key(|o| match &o.add {
                Ok(place) => u8::from(place.line.state != State::Ready),
                Err(_) => 2,
            });
            (!under.is_empty()).then_some((category, under))
        })
        .collect()
}

/// Whether every word of `query` appears in what the offer shows.
pub fn matches(offer: &Offer, query: &str) -> bool {
    let task = &offer.task;
    let mut shown = vec![
        gettextrs::gettext(&task.label),
        gettextrs::gettext(&task.description),
        category_title(&task.category),
    ];
    if let Some(example) = &task.example {
        shown.extend([example.before.clone(), example.after.clone()]);
    }
    let shown = shown.join(" ").to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| shown.contains(word))
}

/// Whether every step that is on runs as the graph stands.
pub fn ready(lines: &[Line]) -> bool {
    lines.iter().all(|line| {
        matches!(
            line.state,
            State::Off | State::Ready | State::Already | State::OtherLanguage(_)
        )
    })
}

/// Whether every step runs once what it needs is downloaded, and none is
/// stuck for another reason: the setup is only waiting for its install.
pub fn runs_once_installed(lines: &[Line]) -> bool {
    lines.iter().all(|line| {
        matches!(
            line.state,
            State::Off | State::Ready | State::Already | State::OtherLanguage(_) | State::Needs(_)
        )
    })
}

/// The Chinese scripts by their own names; other tags read as their
/// language's endonym.
const SCRIPTS: [(&str, &str); 4] = [
    ("zh-Hans", "简体中文"),
    ("zh-Hant", "繁體中文"),
    ("zh-Hant-TW", "繁體中文（台灣）"),
    ("zh-Hant-HK", "繁體中文（香港）"),
];

/// A language tag as a chooser shows it: in that language, never a flag.
pub fn tongue_name(tag: &str) -> String {
    if let Some((_, name)) = SCRIPTS.iter().find(|(known, _)| *known == tag) {
        return (*name).to_owned();
    }
    let tongue = Tongue::parse(tag);
    let name = myna_core::language::endonym(&tongue.language).unwrap_or(&tongue.language);
    match tongue.script.as_deref() {
        None | Some("mixed") => name.to_owned(),
        Some(script) => format!("{name} ({script})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::text_wire::Capability;

    fn model(
        task: &str,
        class: &str,
        language: &str,
        to: &[&str],
        install: Option<&str>,
    ) -> Capability {
        let mut covers =
            std::collections::BTreeMap::from([("language".into(), vec![language.into()])]);
        if !to.is_empty() {
            covers.insert("to".into(), to.iter().map(|t| (*t).into()).collect());
        }
        Capability {
            id: format!("{task}-{language}"),
            task: task.into(),
            class: class.into(),
            covers,
            install: install.map(Into::into),
            ..Default::default()
        }
    }

    fn task(task: &str, label: &str) -> Task {
        Task {
            task: task.into(),
            label: label.into(),
            description: String::new(),
            ..Default::default()
        }
    }

    fn world() -> World {
        World::new(&[
            Served {
                provider: "myna-text".into(),
                models: vec![
                    model("text.cleanup", "edit", "en", &[], None),
                    model(
                        "text.script",
                        "transcode",
                        "zh",
                        &["zh-Hans", "zh-Hant"],
                        None,
                    ),
                ],
                tasks: vec![
                    task("text.cleanup", "Tidy up speech"),
                    task("text.script", "Chinese script"),
                ],
            },
            Served {
                provider: "myna-translation".into(),
                models: vec![
                    model(
                        "text.translate",
                        "translate",
                        "en",
                        &["fr"],
                        Some("model-translate-en-fr"),
                    ),
                    model("text.translate", "translate", "en", &["de"], None),
                    model("text.cleanup", "shout", "en", &[], None),
                ],
                tasks: vec![
                    task("text.translate", "Translate"),
                    task("text.cleanup", "Other"),
                ],
            },
        ])
    }

    fn graph(steps: Vec<GraphStep>) -> Graph {
        Graph::new("c", "C", steps)
    }

    #[test]
    fn a_graph_reads_each_step_from_the_one_before() {
        let world = world();
        let mut off = GraphStep::new("text.cleanup");
        off.on = false;
        let steps = vec![
            GraphStep::new("text.cleanup"),
            GraphStep::new("text.translate").with("to", "de"),
            off,
            GraphStep::new("text.translate").with("to", "fr"),
            GraphStep::new("text.shout"),
        ];
        let lines = lines(&graph(steps), &Tongue::parse("en"), &world);
        let shown: Vec<(String, State)> = lines
            .iter()
            .map(|l| (l.reads.to_string(), l.state.clone()))
            .collect();
        assert_eq!(
            shown,
            [
                ("en".into(), State::Ready),
                ("en".into(), State::Ready),
                ("de".into(), State::Off),
                ("de".into(), State::Unavailable),
                ("de".into(), State::Unknown),
            ]
        );
        assert_eq!(
            lines[1].providers,
            BTreeSet::from(["myna-translation".to_owned()])
        );
        assert!(!ready(&lines));
    }

    #[test]
    fn a_step_that_needs_a_download_names_its_component() {
        let world = world();
        let steps = vec![
            GraphStep::new("text.translate").with("to", "fr"),
            GraphStep::new("text.cleanup"),
        ];
        let lines = lines(&graph(steps), &Tongue::parse("en"), &world);
        let component = Component {
            provider: "myna-translation".into(),
            component: "model-translate-en-fr".into(),
        };
        assert_eq!(lines[0].state, State::Needs(vec![component]));
        assert_eq!(
            (lines[1].reads.to_string(), &lines[1].state),
            ("fr".into(), &State::Unavailable)
        );
        let already = vec![GraphStep::new("text.translate").with("to", "en")];
        assert_eq!(
            super::lines(&graph(already), &Tongue::parse("en"), &world)[0].state,
            State::Already
        );
        assert!(ready(&super::lines(
            &graph(vec![GraphStep::new("text.cleanup")]),
            &Tongue::parse("en"),
            &world
        )));
    }

    #[test]
    fn tasks_labels_and_targets_come_from_the_providers() {
        let world = world();
        let tasks: Vec<&str> = world.tasks().iter().map(|t| t.label.as_str()).collect();
        assert_eq!(tasks, ["Tidy up speech", "Chinese script", "Translate"]);
        assert_eq!(world.label("text.cleanup"), "Tidy up speech");
        assert_eq!(world.label("text.shout"), "text.shout");
        assert_eq!(world.targets("text.translate"), ["de", "fr"]);
        assert_eq!(world.targets("text.script"), ["zh-Hans", "zh-Hant"]);
        assert_eq!(world.targets("text.cleanup"), <[String; 0]>::default());
    }

    fn offered(steps: Vec<GraphStep>, dictated: &str) -> Vec<(String, String)> {
        let offers = offers(&graph(steps), &Tongue::parse(dictated), &world(), "de");
        offers
            .iter()
            .filter_map(|o| {
                let step = &o.add.as_ref().ok()?.step;
                let to = step.params.get("to").cloned().unwrap_or_default();
                Some((o.task.task.clone(), to))
            })
            .collect()
    }

    #[test]
    fn a_step_that_cannot_be_added_is_listed_with_why() {
        let mut off = GraphStep::new("text.cleanup");
        off.on = false;
        let offers = offers(&graph(vec![off]), &Tongue::parse("en"), &world(), "de");
        let shown: Vec<(&str, Option<Blocked>)> = offers
            .iter()
            .map(|o| (o.task.task.as_str(), o.add.as_ref().err().copied()))
            .collect();
        assert_eq!(
            shown,
            [
                ("text.cleanup", Some(Blocked::InGraph)),
                ("text.script", Some(Blocked::NoEffect)),
                ("text.translate", None)
            ]
        );
    }

    #[test]
    fn only_a_step_that_would_change_the_text_is_offered() {
        // No Chinese conversion for English; German installed beats French
        // to download.
        assert_eq!(
            offered(vec![], "en"),
            [
                ("text.cleanup".into(), String::new()),
                ("text.translate".into(), "de".into())
            ]
        );
        // After Chinese text the conversion appears, and nothing English.
        assert_eq!(
            offered(vec![], "zh"),
            [("text.script".into(), "zh-Hans".into())]
        );
        // A tidy already there is not offered twice.
        assert_eq!(
            offered(vec![GraphStep::new("text.cleanup")], "en"),
            [("text.translate".into(), "de".into())]
        );
        // Nothing reads German, so the tidy goes above the translation; no
        // second translation fits without stopping the first.
        let german = graph(vec![GraphStep::new("text.translate").with("to", "de")]);
        let offers = offers(&german, &Tongue::parse("en"), &world(), "de");
        let placed: Vec<(&str, usize)> = offers
            .iter()
            .filter_map(|o| Some((o.task.task.as_str(), o.add.as_ref().ok()?.at)))
            .collect();
        assert_eq!(placed, [("text.cleanup", 0)]);
    }

    #[test]
    fn spoken_commands_go_before_the_edits_that_could_eat_them() {
        let world = World::new(&[Served {
            provider: "s".into(),
            models: vec![
                model("text.cleanup", "edit", "en", &[], None),
                model("text.punctuation", "format", "en", &[], None),
            ],
            tasks: vec![
                task("text.cleanup", "Tidy"),
                Task {
                    category: "commands".into(),
                    ..task("text.punctuation", "Punctuation")
                },
            ],
        }]);
        let steps = graph(vec![GraphStep::new("text.cleanup")]);
        let offers = offers(&steps, &Tongue::parse("en"), &world, "en");
        let at = offers[1].add.as_ref().unwrap().at;
        assert_eq!(at, 0);
    }

    fn commands_world() -> World {
        World::new(&[Served {
            provider: "s".into(),
            models: vec![
                model("text.cleanup", "edit", "en", &[], None),
                model("text.punctuation", "format", "en", &[], None),
                model("text.emoji", "format", "en", &[], None),
            ],
            tasks: vec![
                task("text.cleanup", "Tidy"),
                Task {
                    category: "commands".into(),
                    needs_marked_commands: true,
                    ..task("text.punctuation", "Punctuation")
                },
                Task {
                    category: "commands".into(),
                    ..task("text.emoji", "Emoji")
                },
            ],
        }])
    }

    fn offered_on(provider: &str, steps: Vec<GraphStep>) -> Vec<String> {
        let world = commands_world();
        let kind = myna_graphs::graphs::Kind::Dictation;
        let heard = hearing(kind, Some(provider), None, Some("en"), &world);
        offers(&graph(steps), heard, &world, "en")
            .into_iter()
            .map(|offer| offer.task.task)
            .collect()
    }

    #[test]
    fn spoken_punctuation_is_not_offered_to_a_model_that_never_marks_commands() {
        assert_eq!(
            offered_on("myna-parakeet", vec![]),
            ["text.cleanup", "text.punctuation", "text.emoji"]
        );
        assert_eq!(
            offered_on("myna-nemotron", vec![]),
            ["text.cleanup", "text.emoji"]
        );
        assert_eq!(
            offered_on("myna-nemotron", vec![]),
            offered_on("nemotron", vec![])
        );
    }

    #[test]
    fn every_speech_model_that_writes_no_marks_is_offered_no_spoken_punctuation() {
        for provider in ["myna-nemotron", "myna-indicconformer"] {
            let offered = offered_on(provider, vec![]);
            assert!(
                !offered.contains(&"text.punctuation".to_owned()),
                "{provider}"
            );
            assert!(offered.contains(&"text.cleanup".to_owned()), "{provider}");
        }
    }

    #[test]
    fn a_setup_that_has_the_step_keeps_it_on_a_model_that_never_marks_commands() {
        let steps = vec![GraphStep::new("text.punctuation")];
        let world = commands_world();
        let kind = myna_graphs::graphs::Kind::Dictation;
        let heard = hearing(kind, Some("myna-nemotron"), None, Some("en"), &world);
        let shown = lines(&graph(steps), &heard, &world);
        assert_eq!(shown[0].state, State::Ready);
    }

    #[test]
    fn a_dropdown_lists_only_targets_that_do_something() {
        let steps = graph(vec![GraphStep::new("text.translate").with("to", "en")]);
        let targets = targets_at(&steps, 0, &Tongue::parse("en"), &world());
        assert_eq!(targets, ["de", "fr"]);
        let targets = targets_at(&steps, 0, &Tongue::parse("de"), &world());
        assert!(targets.is_empty(), "{targets:?}");
    }

    #[test]
    fn offers_group_by_known_heading_and_search_by_every_word() {
        let offer = |label: &str, category: &str, state: Option<State>| Offer {
            task: Task {
                category: category.into(),
                ..task("t", label)
            },
            add: state.ok_or(Blocked::NoEffect).map(|state| Placement {
                step: GraphStep::new("t"),
                at: 0,
                line: Line {
                    state,
                    reads: Tongue::parse("en"),
                    providers: BTreeSet::new(),
                    heard: false,
                    for_language: None,
                },
            }),
        };
        let offers = [
            offer("Odd", "weather", Some(State::Ready)),
            offer("Later", "formatting", Some(State::Needs(vec![]))),
            offer("Now", "formatting", Some(State::Ready)),
            offer("Never", "formatting", None),
        ];
        let shown: Vec<(&str, Vec<&str>)> = grouped(&offers)
            .into_iter()
            .map(|(c, o)| (c, o.iter().map(|o| o.task.label.as_str()).collect()))
            .collect();
        assert_eq!(
            shown,
            [
                ("formatting", vec!["Now", "Later", "Never"]),
                ("", vec!["Odd"])
            ]
        );
        assert!(matches(&offers[2], "format NOW"));
        assert!(!matches(&offers[2], "now weather"));
    }

    #[test]
    fn a_tag_reads_in_its_own_language() {
        assert_eq!(tongue_name("fr"), "Français");
        assert_eq!(tongue_name("zh-Hant-TW"), "繁體中文（台灣）");
        assert_eq!(tongue_name("zh-mixed"), "中文");
        assert_eq!(tongue_name("sr-Latn"), "Српски (Latn)");
        assert_eq!(tongue_name("xx"), "xx");
    }

    #[test]
    fn idle_needs_a_step_on_and_none_that_runs() {
        assert!(!idle([]));
        assert!(idle([&State::Unavailable, &State::Unavailable]));
        assert!(!idle([&State::Unavailable, &State::Already]));
        assert!(!idle([&State::Ready]));
    }

    /// myna-translation as the laptop has it: English to Spanish installed,
    /// Chinese to English not.
    fn laptop() -> World {
        World::new(&[
            Served {
                provider: "myna-translation".into(),
                models: vec![
                    model("text.translate", "translate", "en", &["es"], None),
                    model(
                        "text.translate",
                        "translate",
                        "zh-Hans",
                        &["en"],
                        Some("model-translate-zh-hans-en"),
                    ),
                ],
                tasks: vec![task("text.translate", "Translate")],
            },
            Served {
                provider: "myna-text".into(),
                models: vec![model(
                    "text.script",
                    "transcode",
                    "zh",
                    &["zh-Hans", "zh-Hant"],
                    None,
                )],
                tasks: vec![task("text.script", "Chinese script")],
            },
        ])
    }

    fn captions(provider: &str) -> (Graph, Hearing) {
        let mut graph = graph(vec![GraphStep::new("text.translate").with("to", "es")]);
        graph.kind = myna_graphs::graphs::Kind::Captions;
        let hearing = hearing(graph.kind, Some(provider), None, None, &laptop());
        (graph, hearing)
    }

    /// Charles' third and first complaints: the step said it read English
    /// and English was not a target, though the model was hearing Chinese.
    #[test]
    fn a_captions_step_reads_what_the_model_hears_and_offers_english() {
        let (graph, hearing) = captions("myna-whisper");
        assert!(hearing.is_heard());
        let line = &lines(&graph, &hearing, &laptop())[0];
        assert!(line.heard, "the step reads what is heard");
        assert_eq!(line.state, State::Ready, "Chinese to Spanish via English");
        let mut targets = targets_at(&graph, 0, &hearing, &laptop());
        targets.sort();
        assert_eq!(targets, ["en", "es"]);
        let english = Tongue::parse("en");
        assert_eq!(targets_at(&graph, 0, &english, &laptop()), ["es"]);
    }

    #[test]
    fn funasr_captions_read_chinese_and_no_longer_claim_english() {
        let (graph, hearing) = captions("myna-funasr");
        assert!(!hearing.is_heard());
        assert_eq!(hearing.first().language, "zh");
        let line = &lines(&graph, &hearing, &laptop())[0];
        assert!(!line.heard);
        assert_eq!(line.reads.language, "zh");
    }

    #[test]
    fn a_chinese_pair_that_is_not_installed_says_its_component() {
        let (mut graph, hearing) = captions("myna-funasr");
        graph.steps[0] = GraphStep::new("text.translate").with("to", "en");
        let line = &lines(&graph, &hearing, &laptop())[0];
        assert_eq!(
            line.state,
            State::Needs(vec![Component {
                provider: "myna-translation".into(),
                component: "model-translate-zh-hans-en".into(),
            }])
        );
    }

    #[test]
    fn dictation_and_a_model_that_hears_one_language_read_one() {
        let (graph, _) = captions("myna-funasr");
        let one = hearing(
            graph.kind,
            Some("myna-indicconformer"),
            None,
            None,
            &laptop(),
        );
        assert!(!one.is_heard());
        let own = hearing(graph.kind, Some("myna-funasr"), Some("es"), None, &laptop());
        assert_eq!(own.first().language, "es");
        let dictation = hearing(
            myna_graphs::graphs::Kind::Dictation,
            Some("myna-funasr"),
            None,
            None,
            &laptop(),
        );
        assert!(!dictation.is_heard());
        let set = hearing(
            graph.kind,
            Some("myna-whisper"),
            None,
            Some("de"),
            &laptop(),
        );
        assert_eq!(set.first().language, "de");
    }
}
