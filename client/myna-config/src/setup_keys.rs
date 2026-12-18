//! Each setup's own keys, kept on the desktop as shortcuts without GTK.
//!
//! A setup with a recorded shortcut starts a dictation with that setup, so
//! the desktop is given one shortcut per setup, running the daemon's
//! `ToggleSetup`. [`reconcile`] makes the desktop's match what the store
//! says, whatever changed it.

use myna_graphs::graphs::{Graphs, Kind, Trigger};
use myna_platform::activation::{Accelerator, Action, Activation};

use crate::shortcut::{is_setup_id, setup_command};

/// One change that brings the desktop's shortcuts to the store's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Bind {
        id: String,
        keys: Accelerator,
        name: String,
    },
    Clear {
        id: String,
    },
}

/// The setups that should hold keys: a dictation setup with recorded keys
/// and an id a shortcut can carry. Keys the dictation shortcut holds, or an
/// earlier setup has, are not given twice.
pub fn wanted(
    processing: &Graphs,
    dictation: Option<&Accelerator>,
) -> Vec<(String, Accelerator, String)> {
    let mut found: Vec<(String, Accelerator, String)> = Vec::new();
    for graph in &processing.graphs {
        let Some(Trigger::Shortcut { keys: Some(keys) }) = &graph.trigger else {
            continue;
        };
        let Ok(keys) = Accelerator::parse(keys) else {
            continue;
        };
        let taken = |held: &Accelerator| held.same_keys(keys.as_str());
        if graph.kind != Kind::Dictation
            || !is_setup_id(&graph.id)
            || dictation.is_some_and(taken)
            || found.iter().any(|(_, held, _)| taken(held))
        {
            continue;
        }
        found.push((graph.id.clone(), keys, graph.name.clone()));
    }
    found
}

/// Who already has the keys a setup is being given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    /// The dictation shortcut.
    Dictation,
    /// Another setup, by name.
    Setup(String),
}

/// Whether `keys` are Myna's already, for setup `id`: the dictation
/// shortcut's, or another setup's.
pub fn taken(
    processing: &Graphs,
    dictation: Option<&Accelerator>,
    id: &str,
    keys: &Accelerator,
) -> Option<Taken> {
    if dictation.is_some_and(|held| held.same_keys(keys.as_str())) {
        return Some(Taken::Dictation);
    }
    processing
        .graphs
        .iter()
        .filter(|graph| graph.id != id)
        .find(|graph| {
            matches!(&graph.trigger, Some(Trigger::Shortcut { keys: Some(held) }) if keys.same_keys(held))
        })
        .map(|graph| Taken::Setup(graph.name.clone()))
}

/// What to do so the desktop holds exactly `wanted`: clear what it holds
/// that is not wanted, bind what is missing or on other keys.
pub fn plan(wanted: &[(String, Accelerator, String)], held: &[(String, Accelerator)]) -> Vec<Op> {
    let mut ops: Vec<Op> = held
        .iter()
        .filter(|(id, _)| !wanted.iter().any(|(want, _, _)| want == id))
        .map(|(id, _)| Op::Clear { id: id.clone() })
        .collect();
    for (id, keys, name) in wanted {
        let held = held.iter().find(|(held, _)| held == id);
        if !held.is_some_and(|(_, held)| held.same_keys(keys.as_str())) {
            ops.push(Op::Bind {
                id: id.clone(),
                keys: keys.clone(),
                name: name.clone(),
            });
        }
    }
    ops
}

/// Reconcile the desktop against the setups in the settings store. Newer
/// documents are opaque, so their shortcuts must be left untouched too.
pub fn reconcile_stored(desktop: &dyn Activation, settings: &gio::Settings) -> Vec<String> {
    if myna_settings::graphs::newer_version(settings).is_some() {
        return Vec::new();
    }
    let keep = myna_settings::graphs::unshown(settings);
    reconcile_keeping(desktop, &myna_settings::graphs::read(settings), &keep)
}

/// Bring `desktop`'s setup shortcuts to what `processing` stores. The ids of
/// the setups it could not change.
pub fn reconcile(desktop: &dyn Activation, processing: &Graphs) -> Vec<String> {
    reconcile_keeping(desktop, processing, &[])
}

/// [`reconcile`], leaving the shortcuts of the setups in `keep` as they are:
/// those stored that this Myna cannot show, and so are not in `processing`.
fn reconcile_keeping(
    desktop: &dyn Activation,
    processing: &Graphs,
    keep: &[String],
) -> Vec<String> {
    let dictation = desktop.binding().ok().flatten();
    let Ok(held) = desktop.setups() else {
        return Vec::new();
    };
    let mut failed = Vec::new();
    let held: Vec<_> = held
        .into_iter()
        .filter(|(id, _)| !keep.contains(id))
        .collect();
    for op in plan(&wanted(processing, dictation.as_ref()), &held) {
        let (id, done) = match &op {
            Op::Clear { id } => (id, desktop.clear_setup(id)),
            Op::Bind { id, keys, name } => {
                let action = Action {
                    name: format!("Myna: {name}"),
                    command: setup_command(id),
                };
                (id, desktop.bind_setup(id, keys, &action))
            }
        };
        if done.is_err() {
            failed.push(id.clone());
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::graphs::Graph;

    fn keys(text: &str) -> Accelerator {
        Accelerator::parse(text).unwrap()
    }

    fn with_keys(id: &str, keys: &str) -> Graph {
        let mut graph = Graph::new(id, id, vec![]);
        graph.trigger = Some(Trigger::Shortcut {
            keys: Some(keys.into()),
        });
        graph
    }

    fn processing(graphs: Vec<Graph>) -> Graphs {
        Graphs {
            graphs,
            active: None,
        }
    }

    #[test]
    fn only_recorded_dictation_setups_with_a_usable_id_want_keys() {
        let mut captions = with_keys("cap", "<Super>c");
        captions.kind = Kind::Captions;
        let mut dictation_keys = Graph::new("plain", "plain", vec![]);
        dictation_keys.trigger = Some(Trigger::Shortcut { keys: None });
        let stored = processing(vec![
            with_keys("a", "<Super>k"),
            with_keys("Bad Id", "<Super>b"),
            with_keys("broken", "<Bogus>x"),
            captions,
            dictation_keys,
            with_keys("dup", "<Mod4>K"),
            with_keys("taken", "<Super>j"),
            with_keys("b", "<Super>n"),
        ]);
        let ids: Vec<_> = wanted(&stored, Some(&keys("<Super>j")))
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn keys_are_taken_by_the_dictation_shortcut_or_another_setup() {
        let stored = processing(vec![with_keys("a", "<Super>k"), with_keys("b", "<Super>n")]);
        let dictation = keys("<Super>j");
        let taken = |id, text| taken(&stored, Some(&dictation), id, &keys(text));
        assert_eq!(taken("a", "<Mod4>J"), Some(Taken::Dictation));
        assert_eq!(taken("a", "<Super>N"), Some(Taken::Setup("b".into())));
        assert_eq!(taken("a", "<Super>k"), None, "its own");
        assert_eq!(taken("c", "<Super>u"), None);
    }

    #[test]
    fn the_plan_clears_stale_binds_missing_and_leaves_matching_alone() {
        let wanted = vec![
            ("same".to_owned(), keys("<Super>k"), "Same".to_owned()),
            ("moved".to_owned(), keys("<Super>n"), "Moved".to_owned()),
            ("new".to_owned(), keys("<Super>u"), "New".to_owned()),
        ];
        let held = vec![
            ("same".to_owned(), keys("<Mod4>K")),
            ("moved".to_owned(), keys("<Super>m")),
            ("gone".to_owned(), keys("<Super>g")),
        ];
        let ids: Vec<_> = plan(&wanted, &held)
            .into_iter()
            .map(|op| match op {
                Op::Clear { id } => format!("clear {id}"),
                Op::Bind { id, .. } => format!("bind {id}"),
            })
            .collect();
        assert_eq!(ids, ["clear gone", "bind moved", "bind new"]);
        assert_eq!(plan(&[], &[]), <[Op; 0]>::default());
    }
}
