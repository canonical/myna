//! The graph editor without its widgets: what a view shows of each step and
//! every change it can make. A view draws [`steps`] and sends back an
//! [`Edit`] or an [`Install`].

use std::collections::BTreeSet;

use myna_graphs::graphs::{Graph, GraphStep, Graphs, Kind, Source};
use myna_graphs::text::Tongue;

use crate::addons::LanguageRequest;
use crate::step_view::{self, Component, Line, Placement, State, World};

/// A change to one graph.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// A blank name keeps the old one.
    Rename(String),
    Add {
        at: usize,
        step: GraphStep,
    },
    Move {
        from: usize,
        to: usize,
    },
    Remove(usize),
    Switch {
        step: usize,
        on: bool,
    },
    Target {
        step: usize,
        to: String,
    },
    /// The step's settings, replaced whole by what its page stored.
    Params {
        step: usize,
        params: std::collections::BTreeMap<String, String>,
    },
    /// `edit` to the steps of the graph's output `index`, which only that
    /// output runs. Not a rename, a delete or another output's.
    Output {
        index: usize,
        edit: Box<Edit>,
    },
    Delete,
}

/// Make `edit` to graph `id`. False, with nothing to write, when the graph
/// or the step it names is gone.
pub fn apply(processing: &mut Graphs, id: &str, edit: Edit) -> bool {
    let Some(index) = processing.graphs.iter().position(|c| c.id == id) else {
        return false;
    };
    if edit == Edit::Delete {
        // One dictation setup stays in use: another takes over first.
        processing.hand_over(id);
        processing.graphs.remove(index);
        return true;
    }
    let Some(graph) = processing.graphs.get_mut(index) else {
        return false;
    };
    if let Edit::Output { index, edit } = edit {
        let Some(output) = graph.outputs.get_mut(index) else {
            return false;
        };
        if matches!(*edit, Edit::Rename(_) | Edit::Delete | Edit::Output { .. }) {
            return false;
        }
        let mut own = Graphs {
            graphs: vec![Graph::new("o", "o", std::mem::take(&mut output.steps))],
            active: None,
        };
        let done = apply(&mut own, "o", *edit);
        output.steps = own.graphs.remove(0).steps;
        return done;
    }
    let count = graph.steps.len();
    match edit {
        Edit::Rename(name) => {
            if !name.trim().is_empty() {
                name.trim().clone_into(&mut graph.name);
            }
        }
        Edit::Add { at, step } => graph.steps.insert(at.min(count), step),
        Edit::Move { from, to } if from < count && to < count => {
            let step = graph.steps.remove(from);
            graph.steps.insert(to, step);
        }
        Edit::Remove(step) if step < count => {
            graph.steps.remove(step);
        }
        Edit::Switch { step, on } if step < count => {
            if let Some(s) = graph.steps.get_mut(step) {
                s.on = on;
            }
        }
        Edit::Target { step, to } if step < count => {
            if let Some(s) = graph.steps.get_mut(step) {
                s.params.insert("to".into(), to);
            }
        }
        Edit::Params { step, params } if step < count => {
            if let Some(s) = graph.steps.get_mut(step) {
                s.params = params;
            }
        }
        Edit::Move { .. }
        | Edit::Remove(_)
        | Edit::Params { .. }
        | Edit::Switch { .. }
        | Edit::Target { .. }
        | Edit::Output { .. }
        | Edit::Delete => return false,
    }
    true
}

/// What a captions setup listening to `source` is called when nobody named it.
fn named_for(source: &Source) -> String {
    gettextrs::gettext("Caption {source}").replace("{source}", &crate::graphs_view::source(source))
}

/// Listen to `to` instead. A ready-made captions setup that was never given
/// a name of the person's own takes the name of what it now follows, so
/// "Caption a video or call" does not stay on Spotify.
pub fn retarget(graph: &mut Graph, to: Source) {
    let unedited = graph.kind == Kind::Captions
        && graph.origin().is_some_and(|origin| {
            graph.name == origin.name || graph.name == named_for(&graph.source)
        });
    let shipped = graph
        .origin()
        .filter(|origin| origin.source == to)
        .map(|origin| origin.name);
    graph.source = to;
    if unedited {
        graph.name = shipped.unwrap_or_else(|| named_for(&graph.source));
    }
}

/// What to install for a step: downloads of one add-on, or with none the
/// add-on alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub provider: String,
    pub components: Vec<String>,
}

fn downloads(provider: &str, needed: &[Component]) -> Vec<String> {
    needed
        .iter()
        .filter(|c| c.provider == provider && !c.component.is_empty())
        .map(|c| c.component.clone())
        .collect()
}

/// The language the graph's own steps leave `dictated` in: the target of
/// the last one that translates, else `dictated`.
pub fn left_in(graph: &Graph, dictated: &Tongue, world: &World) -> Tongue {
    let lines = step_view::lines(graph, dictated, world);
    let mut left = dictated.clone();
    for (step, line) in graph.steps.iter().zip(lines) {
        let runs = matches!(line.state, State::Ready | State::Needs(_));
        if let (true, true, Some(to)) = (step.on, runs, step.params.get("to")) {
            left = Tongue::parse(to);
        }
    }
    left
}

/// The steps of the graph's Read aloud output, which only that output runs,
/// as [`steps`] shows them. The language they read is the one the graph's
/// own steps leave, which is `dictated` when it has none.
pub fn spoken_steps(graph: &Graph, dictated: &Tongue, world: &World) -> Vec<ShownStep> {
    let Some(own) = graph
        .outputs
        .iter()
        .find(|o| o.sink == myna_graphs::graphs::Sink::Speak)
    else {
        return Vec::new();
    };
    let after = Graph::new("", "", own.steps.clone());
    steps(&after, &left_in(graph, dictated, world), world, |_| false)
}

/// What a step in a graph still needs, from the first add-on it needs
/// something of.
fn step_install(state: &State) -> Option<Install> {
    let State::Needs(needed) = state else {
        return None;
    };
    let provider = needed.first()?.provider.clone();
    let components = downloads(&provider, needed);
    Some(Install {
        provider,
        components,
    })
}

/// What an offered step needs before it can be added: the first add-on of
/// its route that is not on this machine. A step with a language downloads
/// it once chosen; any other needs its model with the add-on.
pub fn offer_install(offer: &Placement, has_addon: impl Fn(&str) -> bool) -> Option<Install> {
    let State::Needs(needed) = &offer.line.state else {
        return None;
    };
    let provider = needed
        .iter()
        .find(|c| !has_addon(&c.provider))?
        .provider
        .clone();
    let components = if offer.step.params.contains_key("to") {
        Vec::new()
    } else {
        downloads(&provider, needed)
    };
    Some(Install {
        provider,
        components,
    })
}

/// The languages a step can be set to, and the one it is set to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Targets {
    pub tags: Vec<String>,
    pub selected: usize,
}

impl ShownStep {
    /// Not installed yet: it runs only once its download is done.
    pub fn waiting(&self) -> bool {
        matches!(self.state, State::Needs(_))
    }

    /// What its switch shows: the choice, unless the step cannot run or is
    /// not installed. The choice is kept and shows again once it can run.
    pub fn shown_on(&self) -> bool {
        self.on && !self.cannot_run && !self.waiting()
    }
}

/// The editor's note when no step switched on can run, and how to ask for
/// the language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Idle {
    pub note: String,
}

/// Said at the top of a setup when every step it has switched on cannot run
/// on `dictated`: the words are typed as they are.
pub fn idle(shown: &[ShownStep], dictated: impl Into<step_view::Hearing>) -> Option<Idle> {
    if !step_view::idle(shown.iter().filter(|s| s.on).map(|s| &s.state)) {
        return None;
    }
    let dictated: step_view::Hearing = dictated.into();
    let language = if dictated.is_heard() {
        gettextrs::gettext("the language heard")
    } else {
        step_view::tongue_name(&dictated.first().to_string())
    };
    Some(Idle {
        note: crate::graphs_view::idle_note(&language),
    })
}

impl Targets {
    pub fn names(&self) -> Vec<String> {
        self.tags
            .iter()
            .map(|t| step_view::tongue_name(t))
            .collect()
    }
}

/// A step as any view shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent UI presentation flags for a graph step"
)]
pub struct ShownStep {
    pub title: String,
    pub state: State,
    /// Its state in words, and whether it can reach the internet.
    pub status: String,
    pub on: bool,
    /// For a step that makes a language or script.
    pub targets: Option<Targets>,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub install: Option<Install>,
    /// Switched on, but nothing makes it run on the text it reads: it shows
    /// as not running whatever was chosen, which stays stored.
    pub cannot_run: bool,
    /// How to ask its plugin for that language, if the plugin takes requests.
    pub request: Option<LanguageRequest>,
    /// Whether its provider declares settings, which open on their own page.
    pub has_settings: bool,
    /// Whether any of them differs from how the step ships.
    pub changed: bool,
}

/// Each step of `graph` as it stands, `networked` saying whether any of a
/// route's providers can reach the internet.
pub fn steps(
    graph: &Graph,
    dictated: impl Into<step_view::Hearing>,
    world: &World,
    networked: impl Fn(&BTreeSet<String>) -> bool,
) -> Vec<ShownStep> {
    let dictated: step_view::Hearing = dictated.into();
    let dictated = &dictated;
    let lines = step_view::lines(graph, dictated, world);
    let count = graph.steps.len();
    let shown = |(index, (step, line)): (usize, (&GraphStep, Line))| {
        let mut status = state_text(&line);
        let settings_changed = world
            .task(&step.task)
            .is_some_and(|t| crate::step_options::changed(t, &step.params));
        if settings_changed {
            status = format!("{status} \u{b7} {}", gettextrs::gettext("Settings changed"));
        }
        if networked(&line.providers) {
            status = format!(
                "{status} · {}",
                gettextrs::gettext("Can reach the internet")
            );
        }
        let targets = step.params.get("to").map(|to| {
            let mut tags = step_view::targets_at(graph, index, dictated, world);
            // What the step is set to stays listed even once it does nothing.
            if !tags.contains(to) {
                tags.insert(0, to.clone());
            }
            let selected = tags.iter().position(|t| t == to).unwrap_or_default();
            Targets { tags, selected }
        });
        let cannot_run = step.on && line.state == State::Unavailable;
        let request = cannot_run
            .then(|| {
                let tag = line.reads.to_string();
                let name = step_view::tongue_name(&tag);
                crate::addons::language_request(&step.task, &world.label(&step.task), &tag, &name)
            })
            .flatten();
        ShownStep {
            title: world.label(&step.task),
            cannot_run,
            request,
            install: step_install(&line.state),
            state: line.state,
            status,
            on: step.on,
            targets,
            can_move_up: index > 0,
            can_move_down: index + 1 < count,
            has_settings: world
                .task(&step.task)
                .is_some_and(|t| !t.options.is_empty()),
            changed: settings_changed,
        }
    };
    graph
        .steps
        .iter()
        .zip(lines)
        .enumerate()
        .map(shown)
        .collect()
}

/// What a step does in its place.
fn state_text(line: &Line) -> String {
    let reads = if line.heard {
        gettextrs::gettext("the language heard")
    } else {
        step_view::tongue_name(&line.reads.to_string())
    };
    let frame = match &line.state {
        State::Off => return gettextrs::gettext("Off"),
        State::Needs(_) => return gettextrs::gettext("Needs a download"),
        State::Unknown => return gettextrs::gettext("No installed provider offers this step"),
        State::OtherLanguage(language) => {
            // TRANSLATORS: a step that converts only {language}, such as 中文.
            let frame = gettextrs::gettext("Only for {language}");
            return frame.replace("{language}", &step_view::tongue_name(language));
        }
        // TRANSLATORS: {language} is the language the step's text is in.
        State::Ready => gettextrs::gettext("Reads {language}"),
        // TRANSLATORS: {language} is the language the step's text is in.
        State::Already => gettextrs::gettext("Nothing to do: already {language}"),
        // TRANSLATORS: {language} is the language the step's text is in.
        State::Unavailable => gettextrs::gettext("Cannot run on {language}"),
    };
    frame.replace("{language}", &reads)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::text_wire::{Capability, Served, Task};

    fn two_graphs() -> Graphs {
        let graph = |id: &str| Graph::new(id, id, vec![GraphStep::new("a"), GraphStep::new("b")]);
        Graphs {
            graphs: vec![graph("one"), graph("two")],
            active: Some("one".into()),
        }
    }

    fn tasks(graph: &Graph) -> Vec<&str> {
        graph.steps.iter().map(|s| s.task.as_str()).collect()
    }

    #[test]
    fn every_edit_changes_only_its_graph() {
        let mut processing = two_graphs();
        let mut make = |edit| assert!(apply(&mut processing, "one", edit));
        make(Edit::Rename("  Mail ".into()));
        make(Edit::Rename(" ".into()));
        make(Edit::Add {
            at: 9,
            step: GraphStep::new("c"),
        });
        make(Edit::Move { from: 2, to: 0 });
        make(Edit::Remove(1));
        make(Edit::Switch { step: 0, on: false });
        make(Edit::Target {
            step: 1,
            to: "fr".into(),
        });
        let graph = &processing.graphs[0];
        assert_eq!(graph.name, "Mail");
        assert_eq!(tasks(graph), ["c", "b"]);
        assert!(!graph.steps[0].on);
        assert_eq!(graph.steps[1].params["to"], "fr");
        assert_eq!(processing.graphs[1], two_graphs().graphs[1]);

        assert!(apply(&mut processing, "one", Edit::Delete));
        assert_eq!(processing.graphs.len(), 1);
        assert_eq!(
            processing.active.as_deref(),
            Some("two"),
            "deleting the setup in use hands dictation to another"
        );
    }

    #[test]
    fn an_edit_to_something_gone_changes_nothing() {
        let mut processing = two_graphs();
        for edit in [
            Edit::Remove(2),
            Edit::Move { from: 0, to: 2 },
            Edit::Switch { step: 2, on: false },
            Edit::Target {
                step: 2,
                to: "fr".into(),
            },
        ] {
            assert!(!apply(&mut processing, "one", edit));
        }
        assert!(!apply(&mut processing, "none", Edit::Delete));
        assert_eq!(processing, two_graphs());
        assert!(apply(&mut processing, "two", Edit::Delete));
        assert_eq!(processing.active.as_deref(), Some("one"));
    }

    fn model(task: &str, class: &str, to: &[&str], install: Option<&str>) -> Capability {
        let mut covers = std::collections::BTreeMap::from([("language".into(), vec!["en".into()])]);
        if !to.is_empty() {
            covers.insert("to".into(), to.iter().map(|t| (*t).into()).collect());
        }
        Capability {
            id: format!("{task}-{}", to.join("-")),
            task: task.into(),
            class: class.into(),
            covers,
            install: install.map(Into::into),
            ..Default::default()
        }
    }

    fn world() -> World {
        let task = |task: &str, label: &str| Task {
            task: task.into(),
            label: label.into(),
            ..Default::default()
        };
        World::new(&[Served {
            provider: "myna-translation".into(),
            models: vec![
                model("text.translate", "translate", &["de"], None),
                model("text.translate", "translate", &["fr"], Some("en-fr")),
                model("text.cleanup", "edit", &[], Some("tagger")),
            ],
            tasks: vec![
                task("text.translate", "Translate"),
                task("text.cleanup", "Tidy"),
            ],
        }])
    }

    #[test]
    fn an_output_step_is_edited_where_it_stands_and_no_other() {
        let mut processing = Graphs {
            graphs: vec![myna_graphs::graphs::presets().remove(3)],
            active: None,
        };
        let id = processing.graphs[0].id.clone();
        let to = |p: &Graphs| p.graphs[0].outputs[1].steps[0].params["to"].clone();
        let aim = |index, edit| Edit::Output {
            index,
            edit: Box::new(edit),
        };
        let target = Edit::Target {
            step: 0,
            to: "es".into(),
        };
        assert!(apply(&mut processing, &id, aim(1, target.clone())));
        assert_eq!(to(&processing), "es");
        assert_eq!(processing.graphs[0].steps, <[GraphStep; 0]>::default());
        assert!(apply(
            &mut processing,
            &id,
            aim(1, Edit::Switch { step: 0, on: false })
        ));
        assert!(!processing.graphs[0].outputs[1].steps[0].on);
        assert!(
            !apply(&mut processing, &id, aim(5, target.clone())),
            "no such output"
        );
        assert!(!apply(&mut processing, &id, aim(1, Edit::Delete)));
        assert!(!apply(&mut processing, &id, aim(1, aim(1, target))));
        assert_eq!(processing.graphs.len(), 1);
    }

    #[test]
    fn the_language_a_graph_leaves_is_where_its_output_steps_start() {
        let graph = Graph::new(
            "g",
            "G",
            vec![GraphStep::new("text.translate").with("to", "de")],
        );
        let left = left_in(&graph, &Tongue::parse("en"), &world());
        assert_eq!(left.language, "de");
        let none = Graph::new("g", "G", vec![]);
        assert_eq!(
            left_in(&none, &Tongue::parse("en"), &world()).language,
            "en"
        );
    }

    #[test]
    fn the_read_aloud_steps_are_shown_and_offer_what_they_lack() {
        let mut graph = myna_graphs::graphs::presets().remove(3);
        let shown = spoken_steps(&graph, &Tongue::parse("en"), &world());
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].title, "Translate");
        assert!(shown[0].install.is_some(), "French is not served");
        graph.outputs[1].steps[0]
            .params
            .insert("to".into(), "de".into());
        let shown = spoken_steps(&graph, &Tongue::parse("en"), &world());
        assert_eq!(shown[0].install, None, "German is served");
        assert_eq!(
            spoken_steps(
                &Graph::new("c", "C", vec![]),
                &Tongue::parse("en"),
                &world()
            ),
            <[ShownStep; 0]>::default()
        );
    }

    #[test]
    fn a_step_on_what_is_heard_says_so_and_lists_english() {
        let mut german = model("text.translate", "translate", &["en"], None);
        german.covers.insert("language".into(), vec!["de".into()]);
        let world = World::new(&[Served {
            provider: "myna-translation".into(),
            models: vec![model("text.translate", "translate", &["de"], None), german],
            tasks: vec![Task {
                task: "text.translate".into(),
                label: "Translate".into(),
                ..Default::default()
            }],
        }]);
        let graph = Graph::new(
            "c",
            "C",
            vec![GraphStep::new("text.translate").with("to", "de")],
        );
        let heard =
            step_view::Hearing::heard(vec![Tongue::parse("en"), Tongue::parse("de")], &world);
        let shown = steps(&graph, &heard, &world, |_| false);
        assert_eq!(shown[0].status, "Reads the language heard");
        assert_eq!(shown[0].targets.as_ref().unwrap().tags, ["de", "en"]);
        let fixed = steps(&graph, &Tongue::parse("en"), &world, |_| false);
        assert_eq!(fixed[0].status, "Reads English");
        assert_eq!(fixed[0].targets.as_ref().unwrap().tags, ["de"]);
    }

    #[test]
    fn a_shown_step_says_what_a_view_can_do_with_it() {
        let graph = Graph::new(
            "c",
            "C",
            vec![
                GraphStep::new("text.cleanup"),
                GraphStep::new("text.translate").with("to", "en"),
            ],
        );
        let shown = steps(&graph, &Tongue::parse("en"), &world(), |_| true);
        assert_eq!(shown[0].title, "Tidy");
        assert_eq!(shown[0].status, "Needs a download · Can reach the internet");
        assert_eq!(shown[0].targets, None);
        let install = Install {
            provider: "myna-translation".into(),
            components: vec!["tagger".into()],
        };
        assert_eq!(shown[0].install, Some(install));
        assert!(!shown[0].can_move_up && shown[0].can_move_down);
        assert!(shown[1].can_move_up && !shown[1].can_move_down);
        let targets = shown[1].targets.as_ref().unwrap();
        assert_eq!(targets.tags, ["en", "de", "fr"]);
        assert_eq!(targets.selected, 0);
        assert_eq!(targets.names()[2], "Français");
        assert_eq!(shown[1].install, None);
    }

    #[test]
    fn an_offer_installs_what_it_lacks() {
        let graph = Graph::new("c", "C", vec![]);
        let offers = step_view::offers(&graph, &Tongue::parse("en"), &world(), "fr");
        let of = |task: &str| {
            let offer = offers.iter().find(|o| o.task.task == task).unwrap();
            offer.add.clone().unwrap()
        };
        // With the add-on here, the row adds the step.
        assert_eq!(offer_install(&of("text.cleanup"), |_| true), None);
        let tidy = offer_install(&of("text.cleanup"), |_| false).unwrap();
        assert_eq!(tidy.components, ["tagger"]);
        // German is served, so the offered translation needs nothing.
        assert_eq!(offer_install(&of("text.translate"), |_| false), None);
        let mut french = of("text.translate");
        french.step = GraphStep::new("text.translate").with("to", "fr");
        french.line.state = of("text.cleanup").line.state;
        let french = offer_install(&french, |_| false).unwrap();
        assert_eq!(french.components, <[String; 0]>::default());
    }

    #[test]
    fn a_step_not_installed_shows_off_and_takes_its_choice_back_once_installed() {
        let step = |state| ShownStep {
            title: "Tidy up speech".into(),
            state,
            status: String::new(),
            on: true,
            targets: None,
            can_move_up: false,
            can_move_down: false,
            install: None,
            cannot_run: false,
            request: None,
            has_settings: false,
            changed: false,
        };
        let waiting = step(State::Needs(Vec::new()));
        assert!(waiting.on && waiting.waiting() && !waiting.shown_on());
        assert!(step(State::Ready).shown_on());
    }

    #[test]
    fn a_step_that_cannot_run_shows_off_and_keeps_its_choice() {
        let graph = Graph::new(
            "c",
            "C",
            vec![
                GraphStep::new("text.cleanup"),
                GraphStep {
                    on: false,
                    ..GraphStep::new("text.translate")
                },
            ],
        );
        let farsi = Tongue::parse("fa");
        let shown = steps(&graph, &farsi, &world(), |_| false);
        assert!(shown[0].on && shown[0].cannot_run && !shown[0].shown_on());
        assert!(
            shown[0].status.starts_with("Cannot run on"),
            "{}",
            shown[0].status
        );
        assert!(
            !shown[1].cannot_run,
            "a step switched off cannot fail to run"
        );
        assert!(graph.steps[0].on, "the stored choice is not rewritten");
        // Back in English the same step can run again, once downloaded: it
        // shows off until then.
        let english = steps(&graph, &Tongue::parse("en"), &world(), |_| false);
        assert!(!english[0].cannot_run && english[0].waiting() && !english[0].shown_on());
        assert_eq!(idle(&english, &Tongue::parse("en")), None);
    }

    #[test]
    fn a_script_converter_on_other_text_is_not_needed_and_asks_for_nothing() {
        let mut script = model("text.script", "transcode", &["zh-Hant-TW"], None);
        script.covers.insert("language".into(), vec!["zh".into()]);
        let world = World::new(&[Served {
            provider: "myna-translation".into(),
            models: vec![model("text.translate", "translate", &["es"], None), script],
            tasks: vec![],
        }]);
        let graph = Graph::new(
            "t",
            "T",
            vec![
                GraphStep::new("text.translate").with("to", "es"),
                GraphStep::new("text.script").with("to", "zh-Hant-TW"),
            ],
        );
        let shown = steps(&graph, &Tongue::parse("en"), &world, |_| false);
        assert!(!shown[1].cannot_run && shown[1].shown_on());
        assert_eq!(shown[1].request, None);
        assert_eq!(shown[1].status, "Only for 中文");
        assert_eq!(idle(&shown, &Tongue::parse("en")), None);
    }

    #[test]
    fn a_setup_where_no_step_can_run_says_so() {
        let graph = Graph::new("c", "C", vec![GraphStep::new("text.cleanup")]);
        let farsi = Tongue::parse("fa");
        let shown = steps(&graph, &farsi, &world(), |_| false);
        let said = idle(&shown, &farsi).unwrap();
        assert_eq!(
            said.note,
            "No step runs in فارسی; your words are typed unchanged"
        );
        let request = shown[0].request.clone().unwrap();
        assert_eq!(
            (request.step.as_str(), request.tag.as_str()),
            ("Tidy", "fa")
        );
        assert!(
            request
                .url
                .starts_with("https://github.com/canonical/myna/issues/new?")
        );
        // A step switched off does not count: the others still cannot run.
        let graph = Graph::new(
            "c",
            "C",
            vec![
                GraphStep::new("text.cleanup"),
                GraphStep {
                    on: false,
                    ..GraphStep::new("text.translate")
                },
            ],
        );
        let shown = steps(&graph, &farsi, &world(), |_| false);
        assert!(idle(&shown, &farsi).is_some());
        let none = Graph::new("c", "C", vec![]);
        assert_eq!(
            idle(&steps(&none, &farsi, &world(), |_| false), &farsi),
            None
        );
    }

    fn shipped(id: &str) -> Graph {
        myna_graphs::graphs::ready_made(Kind::Captions)
            .into_iter()
            .find(|g| g.id == id)
            .unwrap()
    }

    fn firefox() -> Source {
        Source::App {
            name: "Firefox".into(),
        }
    }

    #[test]
    fn a_ready_made_captions_setup_never_named_takes_the_name_of_its_new_input() {
        let mut call = shipped("captions-call");
        retarget(
            &mut call,
            Source::App {
                name: "Spotify".into(),
            },
        );
        assert_eq!(call.name, "Caption Spotify");
        retarget(&mut call, Source::App { name: "mpv".into() });
        assert_eq!(call.name, "Caption mpv", "its own name follows again");
        retarget(&mut call, firefox());
        assert_eq!(
            call.name, "Caption a video or call",
            "back to what it shipped as"
        );
    }

    #[test]
    fn a_name_the_person_gave_or_a_setup_of_their_own_is_left_alone() {
        let mut graph = shipped("captions-call");
        graph.name = "Meeting".into();
        retarget(&mut graph, firefox());
        assert_eq!(graph.name, "Meeting");
        assert_eq!(graph.source, firefox());
        let mut own = Graph::new("mine", "Caption my talks", vec![]);
        own.kind = Kind::Captions;
        retarget(&mut own, firefox());
        assert_eq!(own.name, "Caption my talks");
    }

    #[test]
    fn an_edit_of_the_step_just_past_the_end_changes_nothing() {
        let mut processing = two_graphs();
        let end = processing.graphs[0].steps.len();
        for edit in [
            Edit::Remove(end),
            Edit::Switch {
                step: end,
                on: false,
            },
            Edit::Target {
                step: end,
                to: "fr".into(),
            },
            Edit::Params {
                step: end,
                params: std::collections::BTreeMap::default(),
            },
            Edit::Move { from: end, to: 0 },
            Edit::Move { from: 0, to: end },
        ] {
            assert!(!apply(&mut processing, "one", edit.clone()), "{edit:?}");
        }
        assert_eq!(processing, two_graphs());
    }
}
