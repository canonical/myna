//! What the Processing tab shows of a chain, GTK-free: each step's label,
//! the text it reads and whether it runs, needs a download or cannot run,
//! from what the daemon's providers declare (`text_models`) through the
//! daemon's own solver. Nothing here knows a step by name.

use std::collections::BTreeSet;

use myna_core::chains::Chain;
use myna_core::text::{self, Implementation, Outcome, Skip, Step, Tongue};
use myna_core::text_wire::{Served, Task};

/// Every model the providers serve or could serve, routed as the daemon
/// routes them.
#[derive(Debug, Default)]
pub struct World {
    implementations: Vec<Implementation>,
    /// Who serves `implementations[i]`: its snap, and the component to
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
                        .push((provider.snap.clone(), cap.install.clone()));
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
            .filter(|i| i.task == task && i.class != text::Class::Edit)
            .map(|i| i.produces.to_string())
            .collect();
        targets.into_iter().collect()
    }
}

/// A component a step needs installed.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Component {
    pub snap: String,
    pub component: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Switched off in the chain.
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
}

/// One step as the editor shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub state: State,
    /// The text the step reads, deduced from those before it.
    pub reads: Tongue,
    /// The snaps the step's route runs through.
    pub snaps: BTreeSet<String>,
}

/// Each step of `chain`, in order, on text dictated as `dictated`. A step
/// that needs a download is read as if installed, so the steps after it
/// show what the chain does once it is.
pub fn lines(chain: &Chain, dictated: &Tongue, world: &World) -> Vec<Line> {
    let on: Vec<Step> = chain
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
    chain
        .steps
        .iter()
        .map(|step| {
            let here = reads.clone();
            if !step.on {
                let snaps = BTreeSet::new();
                return Line {
                    state: State::Off,
                    reads: here,
                    snaps,
                };
            }
            let (state, snaps) = match outcomes.next() {
                Some(Outcome::Runs { hops, produces, .. }) => {
                    reads = produces;
                    let owners = hops.iter().map(|hop| &world.owners[hop.implementation]);
                    let snaps = owners.clone().map(|(snap, _)| snap.clone()).collect();
                    let needs: BTreeSet<Component> = owners
                        .filter_map(|(snap, install)| {
                            let component = install.clone()?;
                            Some(Component {
                                snap: snap.clone(),
                                component,
                            })
                        })
                        .collect();
                    let state = if needs.is_empty() {
                        State::Ready
                    } else {
                        State::Needs(needs.into_iter().collect())
                    };
                    (state, snaps)
                }
                Some(Outcome::Skipped(Skip::Already)) => (State::Already, BTreeSet::new()),
                Some(Outcome::Skipped(Skip::Unknown)) => (State::Unknown, BTreeSet::new()),
                Some(Outcome::Skipped(Skip::Unreachable)) | None => {
                    (State::Unavailable, BTreeSet::new())
                }
            };
            Line {
                state,
                reads: here,
                snaps,
            }
        })
        .collect()
}

/// Whether every step that is on runs as the chain stands.
pub fn ready(lines: &[Line]) -> bool {
    lines
        .iter()
        .all(|line| matches!(line.state, State::Off | State::Ready | State::Already))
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
    use myna_core::chains::ChainStep;
    use myna_core::text_wire::Capability;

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
        }
    }

    fn world() -> World {
        World::new(&[
            Served {
                snap: "myna-text".into(),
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
                snap: "myna-translation".into(),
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

    fn chain(steps: Vec<ChainStep>) -> Chain {
        Chain {
            id: "c".into(),
            name: "C".into(),
            steps,
        }
    }

    #[test]
    fn a_chain_reads_each_step_from_the_one_before() {
        let world = world();
        let mut off = ChainStep::new("text.cleanup");
        off.on = false;
        let steps = vec![
            ChainStep::new("text.cleanup"),
            ChainStep::new("text.translate").with("to", "de"),
            off,
            ChainStep::new("text.translate").with("to", "fr"),
            ChainStep::new("text.shout"),
        ];
        let lines = lines(&chain(steps), &Tongue::parse("en"), &world);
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
            lines[1].snaps,
            BTreeSet::from(["myna-translation".to_owned()])
        );
        assert!(!ready(&lines));
    }

    #[test]
    fn a_step_that_needs_a_download_names_its_component() {
        let world = world();
        let steps = vec![
            ChainStep::new("text.translate").with("to", "fr"),
            ChainStep::new("text.cleanup"),
        ];
        let lines = lines(&chain(steps), &Tongue::parse("en"), &world);
        let component = Component {
            snap: "myna-translation".into(),
            component: "model-translate-en-fr".into(),
        };
        assert_eq!(lines[0].state, State::Needs(vec![component]));
        assert_eq!(
            (lines[1].reads.to_string(), &lines[1].state),
            ("fr".into(), &State::Unavailable)
        );
        let already = vec![ChainStep::new("text.translate").with("to", "en")];
        assert_eq!(
            super::lines(&chain(already), &Tongue::parse("en"), &world)[0].state,
            State::Already
        );
        assert!(ready(&super::lines(
            &chain(vec![ChainStep::new("text.cleanup")]),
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
        assert!(world.targets("text.cleanup").is_empty());
    }

    #[test]
    fn a_tag_reads_in_its_own_language() {
        assert_eq!(tongue_name("fr"), "Français");
        assert_eq!(tongue_name("zh-Hant-TW"), "繁體中文（台灣）");
        assert_eq!(tongue_name("zh-mixed"), "中文");
        assert_eq!(tongue_name("sr-Latn"), "Српски (Latn)");
        assert_eq!(tongue_name("xx"), "xx");
    }
}
