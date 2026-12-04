//! How a new setup begins, without GTK: from scratch with every part
//! filled in with a choice that works, or from a ready-made setup.

use myna_audio::{AudioNode, NodeKind};
use myna_core::graphs::{Graph, Graphs, Kind, Output, Sink, Source};
use myna_core::language::ModelFamily;

/// The installed model a captions setup starts on: Nemotron when it is
/// there, else the first that shows words as they are spoken. None when
/// no installed model does.
pub fn captions_model(installed: &[String]) -> Option<String> {
    let streams = |snap: &&String| suits_captions(snap);
    installed
        .iter()
        .find(|snap| ModelFamily::from_snap_name(snap) == Some(ModelFamily::Nemotron))
        .or_else(|| installed.iter().find(streams))
        .cloned()
}

/// Whether `snap` shows words as they are said, which captions need.
pub fn suits_captions(snap: &str) -> bool {
    ModelFamily::from_snap_name(snap).is_some_and(ModelFamily::streams_by_default)
}

/// What captions listen to when nothing was chosen: an application that
/// is playing now, else the computer's output.
pub fn captions_source(nodes: Option<&[AudioNode]>) -> Source {
    let choices = myna_audio::group(nodes.unwrap_or_default());
    choices
        .iter()
        .find(|c| c.kind == NodeKind::App && c.running)
        .map_or_else(|| output_source(nodes), |c| c.source.clone())
}

/// The computer's output, the running one first; unnamed when there is
/// none to name.
pub fn output_source(nodes: Option<&[AudioNode]>) -> Source {
    myna_audio::group(nodes.unwrap_or_default())
        .into_iter()
        .find(|c| c.kind == NodeKind::Sink)
        .map_or_else(unnamed_output, |c| c.source)
}

fn unnamed_output() -> Source {
    Source::Output {
        sink: String::new(),
    }
}

/// A setup of `kind` that can run as created.
pub fn scratch(
    kind: Kind,
    id: &str,
    name: &str,
    nodes: Option<&[AudioNode]>,
    installed: &[String],
) -> Graph {
    let mut graph = Graph::new(id, name, vec![]);
    graph.kind = kind;
    match kind {
        Kind::Dictation => {}
        Kind::File => {
            graph.source = Source::File;
            graph.outputs = Vec::new();
        }
        Kind::Captions => {
            graph.source = captions_source(nodes);
            graph.model.snap = captions_model(installed);
            graph.outputs = vec![Output {
                sink: Sink::Captions,
                steps: Vec::new(),
            }];
        }
    }
    graph
}

/// `ready_made` with what the computer has filled in: its own output,
/// and for captions an installed model that suits them.
pub fn fit(mut ready_made: Graph, nodes: Option<&[AudioNode]>, installed: &[String]) -> Graph {
    if matches!(&ready_made.source, Source::Output { sink } if sink.is_empty()) {
        ready_made.source = output_source(nodes);
    }
    if ready_made.kind == Kind::Captions && ready_made.model.snap.is_none() {
        ready_made.model.snap = captions_model(installed);
    }
    ready_made
}

/// Add ready-made setup `shipped` to `processing`. One that is gone comes
/// back as shipped, under its own id; one still there is copied under
/// `new_id` and `copy_name`, so nothing of the person's own is replaced.
/// The id of the setup added.
pub fn add_ready_made(
    processing: &mut Graphs,
    shipped: Graph,
    new_id: &str,
    copy_name: &str,
) -> String {
    let mut graph = shipped;
    if processing.graph(&graph.id).is_some() {
        graph.id = new_id.to_owned();
        graph.name = copy_name.to_owned();
    }
    let id = graph.id.clone();
    processing.graphs.push(graph);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kind: NodeKind, name: &str, title: &str, running: bool) -> AudioNode {
        AudioNode {
            serial: 1,
            kind,
            name: name.into(),
            title: title.into(),
            media: String::new(),
            running,
        }
    }

    fn snaps(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn captions_start_on_nemotron_when_installed_else_a_model_that_streams() {
        let pick = |names: &[&str]| captions_model(&snaps(names));
        assert_eq!(
            pick(&["myna-parakeet", "myna-nemotron"]).as_deref(),
            Some("myna-nemotron")
        );
        assert_eq!(
            pick(&["myna-whisper", "myna-parakeet"]).as_deref(),
            Some("myna-parakeet")
        );
        assert_eq!(pick(&["myna-whisper"]), None);
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn captions_listen_to_a_playing_app_else_the_output() {
        let nodes = [
            node(NodeKind::Sink, "alsa_output.pci", "Speakers", false),
            node(NodeKind::App, "", "Firefox", false),
            node(NodeKind::App, "", "Totem", true),
        ];
        assert_eq!(
            captions_source(Some(&nodes)),
            Source::App {
                name: "Totem".into()
            }
        );
        assert_eq!(
            captions_source(Some(&nodes[..2])),
            Source::Output {
                sink: "alsa_output.pci".into()
            }
        );
        assert_eq!(captions_source(None), unnamed_output());
    }

    #[test]
    fn a_scratch_captions_setup_is_never_a_microphone() {
        let made = scratch(Kind::Captions, "c", "New", None, &[]);
        assert!(!matches!(
            made.source,
            Source::DefaultMic | Source::Mic { .. }
        ));
        assert_eq!(made.outputs.len(), 1);
        assert_eq!(made.outputs[0].sink, Sink::Captions);
    }

    #[test]
    fn a_scratch_dictation_or_file_setup_keeps_its_kind_s_own_parts() {
        let dictation = scratch(Kind::Dictation, "d", "New", None, &[]);
        assert_eq!(dictation.source, Source::DefaultMic);
        assert_eq!(dictation.outputs, vec![Output::default()]);
        let file = scratch(Kind::File, "f", "New", None, &[]);
        assert_eq!(file.source, Source::File);
        assert!(
            file.outputs.is_empty(),
            "a file setup saves a text file until it is given outputs"
        );
    }

    #[test]
    fn the_output_preset_listens_to_the_computers_output_and_a_model_that_streams() {
        let shipped = myna_core::graphs::caption_presets().remove(1);
        let nodes = [node(NodeKind::Sink, "alsa_output.pci", "Speakers", true)];
        let fitted = fit(shipped, Some(&nodes), &snaps(&["myna-nemotron"]));
        assert_eq!(
            fitted.source,
            Source::Output {
                sink: "alsa_output.pci".into()
            }
        );
        assert_eq!(fitted.model.snap.as_deref(), Some("myna-nemotron"));
        assert!(!fitted.modified());
    }

    #[test]
    fn the_output_preset_still_names_no_app_when_an_app_is_playing() {
        let shipped = myna_core::graphs::caption_presets().remove(1);
        let nodes = [
            node(NodeKind::Sink, "alsa_output.pci", "Speakers", false),
            node(NodeKind::App, "", "Firefox", true),
        ];
        let fitted = fit(shipped, Some(&nodes), &[]);
        assert_eq!(
            fitted.source,
            Source::Output {
                sink: "alsa_output.pci".into()
            }
        );
    }

    #[test]
    fn adding_a_ready_made_setup_that_is_gone_restores_it_under_its_id() {
        let mut processing = Graphs::default();
        let shipped = myna_core::graphs::presets().remove(1);
        let id = add_ready_made(
            &mut processing,
            shipped.clone(),
            "new",
            "Clean and tidy copy",
        );
        assert_eq!(id, "clean-and-tidy");
        assert_eq!(processing.graphs, [shipped]);
    }

    #[test]
    fn adding_one_that_exists_copies_it_and_leaves_the_users_own_alone() {
        let mut processing = Graphs::shipped();
        let mut mine = processing.graph("clean-and-tidy").cloned().unwrap();
        mine.steps.clear();
        *processing.graph_mut("clean-and-tidy").unwrap() = mine.clone();
        let shipped = myna_core::graphs::presets().remove(1);
        let id = add_ready_made(
            &mut processing,
            shipped.clone(),
            "new",
            "Clean and tidy copy",
        );
        assert_eq!(id, "new");
        assert_eq!(processing.graph("clean-and-tidy"), Some(&mine));
        let copy = processing.graph("new").unwrap();
        assert_eq!(copy.name, "Clean and tidy copy");
        assert_eq!(copy.steps, shipped.steps);
        assert_eq!(copy.preset, shipped.preset);
    }
}
