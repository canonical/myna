//! The add-ons Myna offers, GTK-free. Until the store can be searched for
//! them, the application ships a catalog (`data/addons.json`, generated
//! from the add-ons' own manifests) in the shape the daemon publishes what
//! an installed one serves, so a step reads the same installed or not.

use std::sync::LazyLock;

use myna_graphs::graphs::Graphs;
use myna_graphs::text::Tongue;
use myna_graphs::text_wire::{Capability, Served, Task};
use serde::Deserialize;

use crate::step_view::{self, State, World};

/// The curated diarization provider, whose service the set-up executor may restart.
pub const DIARIZATION_SNAP: &str = myna_core::diarization::CURATED[0];

/// One add-on of the catalog: a provider and what it would serve.
#[derive(Debug, Deserialize)]
pub struct Addon {
    pub provider: String,
    /// In English; translated through the template.
    pub name: String,
    pub summary: String,
    /// The kind of plugin it is, such as "Text plugins": the Plugins page's
    /// heading, declared by the plugin so a new kind needs no code.
    pub category: String,
    /// Where its users ask for more, such as a language: the plugin's own
    /// GitHub repository, or none for one that takes no requests.
    #[serde(default)]
    pub repo: String,
    pub tasks: Vec<Task>,
    pub models: Vec<Capability>,
}

pub fn catalog() -> &'static [Addon] {
    static CATALOG: LazyLock<Vec<Addon>> = LazyLock::new(|| {
        #[expect(
            clippy::expect_used,
            reason = "embedded data/addons.json is static and validated by unit tests"
        )]
        serde_json::from_str(include_str!("../data/addons.json")).expect("the catalog reads")
    });
    &CATALOG
}

pub fn addon(provider: &str) -> Option<&'static Addon> {
    catalog().iter().find(|addon| addon.provider == provider)
}

/// The add-on of the catalog that declares `task`.
pub fn addon_of(task: &str) -> Option<&'static Addon> {
    catalog()
        .iter()
        .find(|addon| addon.tasks.iter().any(|t| t.task == task))
}

/// Model `id` as shown: the catalog's label, then the raw id so the model
/// that ran is never in doubt; the id alone for a model the catalog does
/// not know.
pub fn model_label(id: &str) -> String {
    let known = catalog().iter().flat_map(|addon| &addon.models);
    known
        .into_iter()
        .find(|model| model.id == id && !model.label.is_empty())
        .map_or_else(
            || id.to_owned(),
            |model| format!("{} \u{b7} {id}", model.label),
        )
}

/// An add-on Settings installs and removes: a curated text model provider,
/// voice provider or speaker identification provider.
pub fn is_addon(provider: &str) -> bool {
    myna_graphs::text::CURATED.contains(&provider)
        || myna_core::voice_wire::CURATED.contains(&provider)
        || myna_core::diarization::CURATED.contains(&provider)
}

/// A download of the add-on `provider`: `model-` and a slug for a text model
/// provider or speaker identification provider, `voice-` and a slug for a voice
/// provider.
pub fn is_addon_component(provider: &str, name: &str) -> bool {
    let prefix = if myna_graphs::text::CURATED.contains(&provider)
        || myna_core::diarization::CURATED.contains(&provider)
    {
        "model-"
    } else if myna_core::voice_wire::CURATED.contains(&provider) {
        "voice-"
    } else {
        return false;
    };
    name.strip_prefix(prefix).is_some_and(|slug| {
        !slug.is_empty()
            && slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// A request for a plugin to support a language, as the user sees it and
/// as the plugin's repository takes it: one issue per plugin and language,
/// which the others give a thumbs-up, so demand can be counted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageRequest {
    pub plugin: String,
    pub step: String,
    /// The language by its own name, such as "Français".
    pub language: String,
    pub tag: String,
    pub url: String,
}

/// The request for `step` (a task) to read `language`, named `name`, if its
/// plugin takes requests.
pub fn language_request(task: &str, step: &str, tag: &str, name: &str) -> Option<LanguageRequest> {
    let addon = addon_of(task)?;
    let url = language_request_url(&addon.repo, &addon.name, step, name, tag)?;
    Some(LanguageRequest {
        plugin: addon.name.clone(),
        step: step.to_owned(),
        language: name.to_owned(),
        tag: tag.to_owned(),
        url,
    })
}

/// The label every request carries, and the template that files one.
const REQUEST_LABEL: &str = "language-request";
const REQUEST_TEMPLATE: &str = "language-request.yml";

/// Percent-encode `text` for a URL query.
fn encode(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _written = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// A repository's address, if it is a GitHub one: the only host whose issue
/// pages and forms these links build.
fn github_repo(repo: &str) -> Option<&str> {
    let repo = repo.trim_end_matches('/');
    let path = repo.strip_prefix("https://github.com/")?;
    (path.split('/').count() == 2 && !path.contains(['?', '#', ' '])).then_some(repo)
}

/// The issues already asking for `plugin` in `language`: the title of a
/// request is "<plugin>: <language>".
pub fn language_search_url(repo: &str, plugin: &str, language: &str) -> Option<String> {
    let repo = github_repo(repo)?;
    let query = format!("is:issue label:{REQUEST_LABEL} in:title \"{plugin}: {language}\"");
    Some(format!("{repo}/issues?q={}", encode(&query)))
}

/// The form to file a request, filled in, whose first field links the
/// search so an existing request gets a thumbs-up instead.
pub fn language_request_url(
    repo: &str,
    plugin: &str,
    step: &str,
    language: &str,
    tag: &str,
) -> Option<String> {
    let base = github_repo(repo)?;
    let search = language_search_url(repo, plugin, language)?;
    let fields = [
        ("template", REQUEST_TEMPLATE.to_owned()),
        ("labels", REQUEST_LABEL.to_owned()),
        ("title", format!("{plugin}: {language}")),
        ("plugin", plugin.to_owned()),
        ("step", step.to_owned()),
        ("language", format!("{language} ({tag})")),
        ("existing", search),
    ];
    let query: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("{key}={}", encode(value)))
        .collect();
    Some(format!("{base}/issues/new?{}", query.join("&")))
}

/// What can be offered: what each provider serves, then the catalog's
/// add-ons that none serves, every model of theirs to install (one that
/// ships in the provider itself names no component). A served task that
/// declares no heading or example takes the catalog's.
pub fn merged(served: &[Served]) -> Vec<Served> {
    let mut all = served.to_vec();
    for task in all.iter_mut().flat_map(|provider| &mut provider.tasks) {
        let known = catalog().iter().flat_map(|a| &a.tasks);
        let Some(known) = known.into_iter().find(|k| k.task == task.task) else {
            continue;
        };
        if task.category.is_empty() {
            task.category.clone_from(&known.category);
        }
        if task.example.is_none() {
            task.example.clone_from(&known.example);
        }
    }
    let missing = catalog()
        .iter()
        .filter(|addon| !served.iter().any(|s| s.provider == addon.provider));
    all.extend(missing.map(|addon| {
        Served {
            provider: addon.provider.clone(),
            tasks: addon.tasks.clone(),
            models: addon
                .models
                .iter()
                .map(|model| Capability {
                    install: Some(model.install.clone().unwrap_or_default()),
                    ..model.clone()
                })
                .collect(),
        }
    }));
    all
}

/// A downloaded model that can be removed on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    pub component: String,
    pub task: String,
    /// The languages it reads and writes; the same for one that keeps the
    /// language.
    pub from: String,
    pub to: Option<String>,
}

/// The downloaded models of `provider`: those it serves as installed that the
/// catalog says come as a component.
pub fn downloads(provider: &str, served: &[Served]) -> Vec<Download> {
    let Some(addon) = addon(provider) else {
        return Vec::new();
    };
    let here = served.iter().filter(|s| s.provider == provider);
    here.flat_map(|s| &s.models)
        .filter(|model| model.install.is_none())
        .filter_map(|model| {
            let listed = addon.models.iter().find(|m| m.id == model.id)?;
            let first = |key: &str| model.covers.get(key).and_then(|v| v.first()).cloned();
            Some(Download {
                component: listed.install.clone()?,
                task: model.task.clone(),
                from: first("language").unwrap_or_default(),
                to: first("to"),
            })
        })
        .collect()
}

/// The models `provider`, which is serving, lacks for a step that only one
/// model gives: without it the step does nothing, and there is no choice of
/// which to install. A step with a model per language is chosen where the
/// languages are, in a setup.
pub fn missing(provider: &str, served: &[Served]) -> Vec<Download> {
    let (Some(addon), Some(here)) = (
        addon(provider),
        served.iter().find(|s| s.provider == provider),
    ) else {
        return Vec::new();
    };
    let has = |id: &str| {
        here.models
            .iter()
            .any(|m| m.id == id && m.install.is_none())
    };
    addon
        .tasks
        .iter()
        .filter_map(|task| {
            let mut gives = addon.models.iter().filter(|m| m.task == task.task);
            let (Some(only), None) = (gives.next(), gives.next()) else {
                return None;
            };
            Some(only).filter(|m| !has(&m.id)).and_then(download)
        })
        .collect()
}

/// `listed`, a model of the catalog, as a download, if it is one.
fn download(listed: &Capability) -> Option<Download> {
    let first = |key: &str| listed.covers.get(key).and_then(|v| v.first()).cloned();
    Some(Download {
        component: listed.install.clone()?,
        task: listed.task.clone(),
        from: first("language").unwrap_or_default(),
        to: first("to"),
    })
}

/// What `served` lists once `component` of `provider`, or with none the whole
/// provider, is removed: the provider gone, or its models of that component
/// back to ones it lacks.
pub fn without(served: &[Served], provider: &str, component: Option<&str>) -> Vec<Served> {
    let mut left = served.to_vec();
    match component {
        None => left.retain(|s| s.provider != provider),
        Some(component) => {
            let gone: Vec<String> = downloads(provider, served)
                .into_iter()
                .filter(|d| d.component == component)
                .map(|d| d.component)
                .collect();
            let listed = addon(provider).into_iter().flat_map(|a| &a.models);
            let ids: Vec<&str> = listed
                .filter(|m| m.install.as_ref().is_some_and(|c| gone.contains(c)))
                .map(|m| m.id.as_str())
                .collect();
            for model in left
                .iter_mut()
                .filter(|s| s.provider == provider)
                .flat_map(|s| &mut s.models)
            {
                if ids.contains(&model.id.as_str()) {
                    model.install = Some(component.to_owned());
                }
            }
        }
    }
    left
}

/// The names of the graphs with a step that runs now and would not once
/// `component` of `provider`, or with none the whole provider, is gone.
pub fn used_by(
    processing: &Graphs,
    dictated: &Tongue,
    served: &[Served],
    provider: &str,
    component: Option<&str>,
) -> Vec<String> {
    let left = without(served, provider, component);
    let (now, then) = (World::new(&merged(served)), World::new(&merged(&left)));
    let breaks = |graph: &&myna_graphs::graphs::Graph| {
        let before = step_view::lines(graph, dictated, &now);
        let after = step_view::lines(graph, dictated, &then);
        let pairs = before.iter().zip(&after);
        pairs
            .into_iter()
            .any(|(b, a)| b.state == State::Ready && a.state != State::Ready)
    };
    let used = processing.graphs.iter().filter(breaks);
    used.map(|graph| graph.name.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A release tag publishes the snaps `snaps.yml` builds to `latest/edge`,
    /// the channel a release deb installs from: an add-on Settings offers
    /// that the workflow does not build would fail to install from it.
    #[test]
    fn every_addon_settings_offers_is_a_snap_the_release_builds() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../.github/workflows/snaps.yml"
        );
        // The deb's source package carries no .github: the check is the tree's.
        let Ok(workflow) = std::fs::read_to_string(path) else {
            assert!(
                !std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.git")).exists(),
                "snaps.yml is missing from a git checkout"
            );
            return;
        };
        let built: Vec<String> = workflow
            .lines()
            .find_map(|line| line.trim().strip_prefix("snap: ["))
            .and_then(|rest| rest.strip_suffix(']'))
            .expect("the snap list in snaps.yml")
            .split(',')
            .map(|short| {
                let short = short.trim();
                if short == "myna" {
                    short.to_owned()
                } else {
                    format!("myna-{short}")
                }
            })
            .collect();
        let mut offered: Vec<&str> = Vec::new();
        offered.extend(myna_graphs::text::CURATED.iter().copied());
        offered.extend(myna_core::voice_wire::CURATED.iter().copied());
        offered.extend(myna_core::diarization::CURATED.iter().copied());
        for provider in offered {
            assert!(
                built.iter().any(|name| name == provider),
                "{provider} is offered as an add-on but snaps.yml does not build it"
            );
        }
    }

    #[test]
    fn an_addon_download_is_a_text_model_or_a_voice_of_its_own_kind() {
        assert!(is_addon("myna-text") && is_addon("myna-piper") && !is_addon("myna"));
        assert!(is_addon_component("myna-text", "model-disfluency-en"));
        assert!(is_addon_component("myna-piper", "voice-en-us-norman"));
        assert!(is_addon("myna-diarization"));
        assert!(is_addon_component(
            "myna-diarization",
            "model-nemotron-3-diarization-int8"
        ));
        for (provider, component) in [
            ("myna-piper", "model-x"),
            ("myna-text", "voice-en-us-norman"),
            ("myna-piper", "voice-"),
            ("myna-piper", "voice-../x"),
            ("myna-piper", "voice-EN"),
            ("myna-whisper", "model-x"),
            ("myna-diarization", "voice-x"),
            ("myna-diarization", "model-"),
            ("myna-diarization", "model-../x"),
        ] {
            assert!(
                !is_addon_component(provider, component),
                "{provider}+{component}"
            );
        }
    }

    #[test]
    fn a_model_reads_as_its_catalog_label_and_id_and_an_unknown_one_as_its_id() {
        assert_eq!(
            model_label("myna-disfluency-en"),
            "Filler word tagger (English) \u{b7} myna-disfluency-en"
        );
        assert_eq!(model_label("myna-cleanup-en"), "myna-cleanup-en");
    }
    use myna_graphs::graphs::{Graph, GraphStep};

    /// `provider` serving its whole catalog with the `installed` components in.
    fn serving(provider: &str, installed: &[&str]) -> Served {
        let addon = addon(provider).expect("in the catalog");
        let models = addon.models.iter().map(|model| {
            let mut model = model.clone();
            if model
                .install
                .as_deref()
                .is_some_and(|c| installed.contains(&c))
            {
                model.install = None;
            }
            model
        });
        Served {
            provider: provider.into(),
            models: models.collect(),
            tasks: addon.tasks.clone(),
        }
    }

    fn offered(served: &[Served], dictated: &str) -> Vec<(String, State)> {
        let graph = Graph::new("c", "C", vec![]);
        let world = World::new(&merged(served));
        step_view::offers(&graph, &Tongue::parse(dictated), &world, "en")
            .into_iter()
            .filter_map(|o| Some((o.task.task, o.add.ok()?.line.state)))
            .collect()
    }

    #[test]
    fn with_nothing_installed_english_is_offered_every_step_but_chinese() {
        let offers = offered(&[], "en");
        let tasks: Vec<&str> = offers.iter().map(|(task, _)| task.as_str()).collect();
        assert_eq!(
            tasks,
            [
                "text.cleanup",
                "text.numbers",
                "text.addresses",
                "text.punctuation",
                "text.emoji",
                "text.translate"
            ]
        );
        assert!(offers.iter().all(|(_, s)| matches!(s, State::Needs(_))));
    }

    #[test]
    fn an_installed_add_ons_rules_are_ready_and_a_model_still_downloads() {
        let offers = offered(&[serving("myna-text", &[])], "en");
        let ready = |task: &str| offers.iter().any(|(t, s)| t == task && *s == State::Ready);
        assert!(ready("text.numbers") && ready("text.emoji"));
        assert!(!ready("text.cleanup"));
    }

    #[test]
    fn after_a_translation_the_english_steps_are_still_offered_above_it() {
        let served = [
            serving("myna-text", &["model-disfluency-en"]),
            serving("myna-translation", &["model-translate-en-es"]),
        ];
        let graph = Graph::new(
            "c",
            "C",
            vec![
                GraphStep::new("text.cleanup"),
                GraphStep::new("text.translate").with("to", "es"),
            ],
        );
        let world = World::new(&merged(&served));
        let offers = step_view::offers(&graph, &Tongue::parse("en"), &world, "en");
        let at = |task: &str| {
            let offer = offers.iter().find(|o| o.task.task == task)?;
            Some(offer.add.as_ref().ok()?.at)
        };
        for task in ["text.numbers", "text.addresses"] {
            assert_eq!(at(task), Some(1), "{task}");
        }
        // Commands act on what was said, so they go first.
        for task in ["text.punctuation", "text.emoji"] {
            assert_eq!(at(task), Some(0), "{task}");
        }
        assert_eq!(at("text.translate"), Some(2));
        assert_eq!(at("text.cleanup"), None);
    }

    #[test]
    fn an_older_provider_still_has_headings_and_examples() {
        let mut old = serving("myna-translation", &[]);
        old.tasks[0].category.clear();
        old.tasks[0].example = None;
        let task = &merged(&[old])[0].tasks[0];
        assert_eq!(task.category, "language");
        assert!(task.example.is_some());
    }

    #[test]
    fn removing_a_model_names_the_graphs_that_would_stop_running() {
        let served = [serving(
            "myna-translation",
            &["model-translate-en-fr", "model-translate-en-de"],
        )];
        assert_eq!(
            downloads("myna-translation", &served).len(),
            2,
            "{served:?}"
        );
        let graph = |name: &str, to: &str| {
            Graph::new(
                name,
                name,
                vec![GraphStep::new("text.translate").with("to", to)],
            )
        };
        let processing = Graphs {
            graphs: vec![graph("French", "fr"), graph("German", "de")],
            active: None,
        };
        let en = Tongue::parse("en");
        let of = |component| used_by(&processing, &en, &served, "myna-translation", component);
        assert_eq!(of(Some("model-translate-en-fr")), ["French"]);
        assert_eq!(of(None), ["French", "German"]);
    }

    /// The daemon says a model is gone only after it restarts and scans.
    /// Asking what removing the add-on breaks from what it served before
    /// the removal names a setup that no longer runs: the question Settings
    /// asks with the stale list, and does not with `without`.
    #[test]
    fn a_model_removed_a_moment_ago_does_not_count_as_used() {
        let served = [serving("myna-translation", &["model-translate-en-fr"])];
        let processing = Graphs {
            graphs: vec![Graph::new(
                "New setup",
                "New setup",
                vec![GraphStep::new("text.translate").with("to", "fr")],
            )],
            active: None,
        };
        let en = Tongue::parse("en");
        let asked = |served: &[Served]| used_by(&processing, &en, served, "myna-translation", None);
        assert_eq!(asked(&served), ["New setup"], "the stale list");
        let fresh = without(&served, "myna-translation", Some("model-translate-en-fr"));
        assert!(asked(&fresh).is_empty(), "{fresh:?}");
        let gone = without(&served, "myna-translation", None);
        assert!(gone.iter().all(|s| s.provider != "myna-translation"));
    }

    #[test]
    fn a_language_request_is_one_search_and_one_prefilled_form() {
        let repo = "https://github.com/canonical/myna/";
        assert_eq!(
            language_search_url(repo, "Writing Tools", "Français").unwrap(),
            "https://github.com/canonical/myna/issues?q=is%3Aissue%20label%3Alanguage-request%20in%3Atitle%20%22Writing%20Tools%3A%20Fran%C3%A7ais%22"
        );
        let url = language_request_url(repo, "Writing Tools", "Emoji", "Français", "fr").unwrap();
        let (base, query) = url.split_once('?').unwrap();
        assert_eq!(base, "https://github.com/canonical/myna/issues/new");
        for expected in [
            "template=language-request.yml",
            "labels=language-request",
            "title=Writing%20Tools%3A%20Fran%C3%A7ais",
            "step=Emoji",
            "language=Fran%C3%A7ais%20%28fr%29",
        ] {
            assert!(
                query.split('&').any(|p| p == expected),
                "{expected} in {query}"
            );
        }
        assert!(
            query.contains("existing=https%3A%2F%2Fgithub.com%2Fcanonical%2Fmyna%2Fissues%3Fq%3D")
        );
        assert!(!url.contains(' ') && !url.contains("ç"));
    }

    #[test]
    fn only_a_plugins_own_github_repository_takes_requests() {
        for repo in [
            "",
            "http://github.com/a/b",
            "https://example.com/a/b",
            "https://github.com/a",
            "https://github.com/a/b?x=1",
            "https://github.com/a/b/c",
        ] {
            assert_eq!(
                language_request_url(repo, "P", "S", "L", "l"),
                None,
                "{repo}"
            );
        }
        assert!(
            language_request_url(
                "https://github.com/someone/their-plugin",
                "P",
                "S",
                "L",
                "l"
            )
            .unwrap()
            .starts_with("https://github.com/someone/their-plugin/issues/new?")
        );
    }

    #[test]
    fn the_catalog_names_each_plugins_repository() {
        assert!(catalog().iter().all(|a| github_repo(&a.repo).is_some()));
        let request = language_request("text.emoji", "Emoji", "fr", "Français").unwrap();
        assert_eq!(request.plugin, "Writing Tools");
        assert_eq!(language_request("not.a.task", "X", "fr", "Français"), None);
    }
}
