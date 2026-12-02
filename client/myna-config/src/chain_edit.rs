//! The chain editor without its widgets: what a view shows of each step and
//! every change it can make. A view draws [`steps`] and sends back an
//! [`Edit`] or an [`Install`].

use std::collections::BTreeSet;

use myna_core::chains::{Chain, ChainStep, Processing};
use myna_core::text::Tongue;
use myna_core::text_wire::Example;

use crate::chain_view::{self, Component, Line, Placement, State, World};

/// Which editor draws a chain's steps. A developer's switch while the
/// design is open, never offered to users.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    /// One row per step.
    #[default]
    List,
    /// The chain read as a sentence.
    Sentences,
}

impl View {
    pub const ENV: &str = "MYNA_CONFIG_EDITOR";

    pub fn named(name: &str) -> Self {
        match name {
            "sentences" => Self::Sentences,
            _ => Self::List,
        }
    }

    pub fn from_env() -> Self {
        Self::named(&std::env::var(Self::ENV).unwrap_or_default())
    }
}

/// A change to one chain.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// A blank name keeps the old one.
    Rename(String),
    Add {
        at: usize,
        step: ChainStep,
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
    Delete,
}

/// Make `edit` to chain `id`. False, with nothing to write, when the chain
/// or the step it names is gone.
pub fn apply(processing: &mut Processing, id: &str, edit: Edit) -> bool {
    let Some(index) = processing.chains.iter().position(|c| c.id == id) else {
        return false;
    };
    if edit == Edit::Delete {
        processing.chains.remove(index);
        if processing.active.as_deref() == Some(id) {
            processing.active = None;
        }
        return true;
    }
    let chain = &mut processing.chains[index];
    let count = chain.steps.len();
    match edit {
        Edit::Rename(name) => {
            if !name.trim().is_empty() {
                chain.name = name.trim().to_owned();
            }
        }
        Edit::Add { at, step } => chain.steps.insert(at.min(count), step),
        Edit::Move { from, to } if from < count && to < count => {
            let step = chain.steps.remove(from);
            chain.steps.insert(to, step);
        }
        Edit::Remove(step) if step < count => {
            chain.steps.remove(step);
        }
        Edit::Switch { step, on } if step < count => chain.steps[step].on = on,
        Edit::Target { step, to } if step < count => {
            chain.steps[step].params.insert("to".into(), to);
        }
        Edit::Move { .. }
        | Edit::Remove(_)
        | Edit::Switch { .. }
        | Edit::Target { .. }
        | Edit::Delete => return false,
    }
    true
}

/// What to install for a step: downloads of one add-on, or with none the
/// add-on alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub snap: String,
    pub components: Vec<String>,
}

fn downloads(snap: &str, needed: &[Component]) -> Vec<String> {
    needed
        .iter()
        .filter(|c| c.snap == snap && !c.component.is_empty())
        .map(|c| c.component.clone())
        .collect()
}

/// What a step in a chain still needs, from the first add-on it needs
/// something of.
fn step_install(state: &State) -> Option<Install> {
    let State::Needs(needed) = state else {
        return None;
    };
    let snap = needed.first()?.snap.clone();
    let components = downloads(&snap, needed);
    Some(Install { snap, components })
}

/// What an offered step needs before it can be added: the first add-on of
/// its route that is not on this machine. A step with a language downloads
/// it once chosen; any other needs its model with the add-on.
pub fn offer_install(offer: &Placement, has_addon: impl Fn(&str) -> bool) -> Option<Install> {
    let State::Needs(needed) = &offer.line.state else {
        return None;
    };
    let snap = needed.iter().find(|c| !has_addon(&c.snap))?.snap.clone();
    let components = if offer.step.params.contains_key("to") {
        Vec::new()
    } else {
        downloads(&snap, needed)
    };
    Some(Install { snap, components })
}

/// The languages a step can be set to, and the one it is set to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Targets {
    pub tags: Vec<String>,
    pub selected: usize,
}

impl Targets {
    pub fn names(&self) -> Vec<String> {
        self.tags
            .iter()
            .map(|t| chain_view::tongue_name(t))
            .collect()
    }
}

/// A step as any view shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// What its provider says it does, as text before and after.
    pub example: Option<Example>,
}

/// Each step of `chain` as it stands, `networked` saying whether any of a
/// route's snaps can reach the internet.
pub fn steps(
    chain: &Chain,
    dictated: &Tongue,
    world: &World,
    networked: impl Fn(&BTreeSet<String>) -> bool,
) -> Vec<ShownStep> {
    let lines = chain_view::lines(chain, dictated, world);
    let count = chain.steps.len();
    let shown = |(index, (step, line)): (usize, (&ChainStep, Line))| {
        let mut status = state_text(&line);
        if networked(&line.snaps) {
            status = format!(
                "{status} · {}",
                gettextrs::gettext("Can reach the internet")
            );
        }
        let targets = step.params.get("to").map(|to| {
            let mut tags = chain_view::targets_at(chain, index, dictated, world);
            // What the step is set to stays listed even once it does nothing.
            if !tags.contains(to) {
                tags.insert(0, to.clone());
            }
            let selected = tags.iter().position(|t| t == to).unwrap_or_default();
            Targets { tags, selected }
        });
        ShownStep {
            title: world.label(&step.task),
            install: step_install(&line.state),
            state: line.state,
            status,
            on: step.on,
            targets,
            can_move_up: index > 0,
            can_move_down: index + 1 < count,
            example: world
                .tasks()
                .iter()
                .find(|task| task.task == step.task)
                .and_then(|task| task.example.clone()),
        }
    };
    chain
        .steps
        .iter()
        .zip(lines)
        .enumerate()
        .map(shown)
        .collect()
}

/// What a step does in its place.
fn state_text(line: &Line) -> String {
    let reads = chain_view::tongue_name(&line.reads.to_string());
    let frame = match &line.state {
        State::Off => return gettextrs::gettext("Off"),
        State::Needs(_) => return gettextrs::gettext("Needs a download"),
        State::Unknown => return gettextrs::gettext("No installed provider offers this step"),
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
    use myna_core::text_wire::{Capability, Served, Task};

    fn two_chains() -> Processing {
        let chain = |id: &str| Chain {
            id: id.into(),
            name: id.into(),
            steps: vec![ChainStep::new("a"), ChainStep::new("b")],
        };
        Processing {
            chains: vec![chain("one"), chain("two")],
            active: Some("one".into()),
        }
    }

    fn tasks(chain: &Chain) -> Vec<&str> {
        chain.steps.iter().map(|s| s.task.as_str()).collect()
    }

    #[test]
    fn every_edit_changes_only_its_chain() {
        let mut processing = two_chains();
        let mut make = |edit| assert!(apply(&mut processing, "one", edit));
        make(Edit::Rename("  Mail ".into()));
        make(Edit::Rename(" ".into()));
        make(Edit::Add {
            at: 9,
            step: ChainStep::new("c"),
        });
        make(Edit::Move { from: 2, to: 0 });
        make(Edit::Remove(1));
        make(Edit::Switch { step: 0, on: false });
        make(Edit::Target {
            step: 1,
            to: "fr".into(),
        });
        let chain = &processing.chains[0];
        assert_eq!(chain.name, "Mail");
        assert_eq!(tasks(chain), ["c", "b"]);
        assert!(!chain.steps[0].on);
        assert_eq!(chain.steps[1].params["to"], "fr");
        assert_eq!(processing.chains[1], two_chains().chains[1]);

        assert!(apply(&mut processing, "one", Edit::Delete));
        assert_eq!(processing.chains.len(), 1);
        assert_eq!(processing.active, None);
    }

    #[test]
    fn an_edit_to_something_gone_changes_nothing() {
        let mut processing = two_chains();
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
        assert_eq!(processing, two_chains());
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
            snap: "myna-translation".into(),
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
    fn a_shown_step_says_what_a_view_can_do_with_it() {
        let chain = Chain {
            id: "c".into(),
            name: "C".into(),
            steps: vec![
                ChainStep::new("text.cleanup"),
                ChainStep::new("text.translate").with("to", "en"),
            ],
        };
        let shown = steps(&chain, &Tongue::parse("en"), &world(), |_| true);
        assert_eq!(shown[0].title, "Tidy");
        assert_eq!(shown[0].status, "Needs a download · Can reach the internet");
        assert_eq!(shown[0].targets, None);
        let install = Install {
            snap: "myna-translation".into(),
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
        assert_eq!(shown[0].example, None);
    }

    #[test]
    fn an_offer_installs_what_it_lacks() {
        let chain = Chain {
            id: "c".into(),
            name: "C".into(),
            steps: Vec::new(),
        };
        let offers = chain_view::offers(&chain, &Tongue::parse("en"), &world(), "fr");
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
        french.step = ChainStep::new("text.translate").with("to", "fr");
        french.line.state = of("text.cleanup").line.state;
        let french = offer_install(&french, |_| false).unwrap();
        assert!(french.components.is_empty());
    }

    #[test]
    fn only_a_known_name_leaves_the_list() {
        assert_eq!(View::named("sentences"), View::Sentences);
        for name in ["list", "", "Sentences", "canvas"] {
            assert_eq!(View::named(name), View::List, "{name}");
        }
    }
}
