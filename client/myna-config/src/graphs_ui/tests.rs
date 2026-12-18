#![cfg(test)]

use super::*;
use super::{models::*, outputs::*, sources::source_chip};
use crate::processing_ui::tests::{all, installed};
use myna_graphs::graphs::{self, Output, Sink, Source};
use myna_graphs::graphs::{GraphStep, Graphs};
use std::path::Path;

#[test]
fn newer_setups_show_a_notice_instead_of_editing_controls() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page) = installed(&Graphs::shipped());
        let newer = r#"{"version":99,"future":true}"#;
        ui.settings.set_string(graphs::KEY_GRAPHS, newer).unwrap();
        open(&ui, Kind::Dictation);
        let advanced = ui.advanced.borrow();
        let group = advanced[0].groups.borrow()[0].clone();
        assert!(
            group
                .description()
                .unwrap_or_default()
                .contains("newer version of Myna")
        );
        assert!(group.header_suffix().is_none());
        let mut widgets = Vec::new();
        all(page.upcast_ref(), &mut widgets);
        assert!(!widgets.iter().any(ObjectExt::is::<gtk::CheckButton>));
        assert_eq!(ui.settings.string(graphs::KEY_GRAPHS), newer);
    });
}

fn card_of(graph: &Graph) -> gtk::Box {
    let (ui, _page) = installed(&Graphs::shipped());
    card(&ui, graph, &[], false)
}

fn chips(card: &gtk::Box, class: &str) -> Vec<gtk::Widget> {
    let mut widgets = Vec::new();
    all(card.upcast_ref(), &mut widgets);
    widgets
        .into_iter()
        .filter(|w| w.is::<gtk::MenuButton>() && w.has_css_class(class))
        .collect()
}

fn with_sinks(sinks: &[Sink]) -> Graph {
    let mut graph = Graph::new("g", "Mine", vec![]);
    graph.outputs = sinks
        .iter()
        .map(|sink| Output {
            sink: sink.clone(),
            steps: Vec::new(),
        })
        .collect();
    graph
}

fn chip_words_wrap(chip: &gtk::MenuButton) -> bool {
    let mut inside = Vec::new();
    all(chip.upcast_ref(), &mut inside);
    inside
        .iter()
        .find_map(|w| w.downcast_ref::<gtk::Label>())
        .expect("the chip's words")
        .wraps()
}

#[test]
fn a_chip_breaks_its_words_on_a_card_and_keeps_them_whole_in_a_row() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        let graph = ui.processing().graphs[0].clone();
        assert!(chip_words_wrap(&source_chip(&ui, &graph)));
        assert!(!chip_words_wrap(&source_chip_with(&ui, &graph, false)));
        assert!(chip_words_wrap(&model_chip(
            &ui,
            &graph,
            &[],
            None,
            "Firefox"
        )));
        assert!(!chip_words_wrap(&model_chip_with(
            &ui, &graph, "Firefox", false
        )));
    });
}

#[test]
fn a_setup_shows_a_chip_per_output_and_one_to_add_another() {
    crate::ui::on_gtk_thread(|| {
        let card = card_of(&with_sinks(&[Sink::Type]));
        assert_eq!(chips(&card, "output").len(), 1);
        let add = chips(&card, "add");
        assert_eq!(add.len(), 1, "an Add Output chip");

        let card = card_of(&with_sinks(&[Sink::Type, Sink::Speak]));
        assert_eq!(chips(&card, "output").len(), 2);
        assert_eq!(chips(&card, "add").len(), 1);
    });
}

#[test]
fn a_picked_file_is_an_output_only_once_the_daemon_can_open_it() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        ui.add_graph(Kind::Captions);
        let id = ui.processing().graphs.last().unwrap().id.clone();
        let outputs = |ui: &ProcessingUi| ui.processing().graph(&id).unwrap().outputs.clone();
        let before = outputs(&ui);
        let weak = Rc::downgrade(&ui);
        let picked = Path::new("/home/u/Desktop/caps.txt");
        let refused = crate::file_grant::GrantError::Refused("no portal".into());
        file_granted(&weak, &id, None, picked, Err(refused));
        assert_eq!(outputs(&ui), before, "a refused grant adds nothing");
        let doc = std::path::PathBuf::from("/run/user/1000/doc/ab12/caps.txt");
        file_granted(&weak, &id, None, picked, Ok(doc.clone()));
        let after = outputs(&ui);
        assert_eq!(after.len(), before.len() + 1);
        assert_eq!(
            after.last().unwrap().sink,
            graphs::picked_file(picked, &doc)
        );
    });
}

#[test]
fn the_add_chip_offers_only_outputs_not_there_yet() {
    crate::ui::on_gtk_thread(|| {
        let card = card_of(&with_sinks(&[Sink::Type]));
        let add = chips(&card, "add")
            .remove(0)
            .downcast::<gtk::MenuButton>()
            .unwrap();
        let popover = add.popover().expect("a menu");
        let mut widgets = Vec::new();
        all(popover.child().unwrap().upcast_ref(), &mut widgets);
        let item = |label: &str| {
            widgets
                .iter()
                .find(|w| {
                    w.is::<gtk::Button>() && {
                        let mut inner = Vec::new();
                        all(w, &mut inner);
                        inner.iter().any(|i| {
                            i.downcast_ref::<gtk::Label>()
                                .is_some_and(|l| l.label() == label)
                        })
                    }
                })
                .unwrap_or_else(|| panic!("no item {label}"))
                .clone()
        };
        assert!(!item("Type into the app").is_sensitive());
        assert!(item("Read aloud").is_sensitive());
        assert!(item("Save to a New File…").is_sensitive());
    });
}

#[test]
fn the_last_output_cannot_be_removed_and_others_can() {
    crate::ui::on_gtk_thread(|| {
        let remove = |graph: &Graph| {
            let card = card_of(graph);
            let mut found = false;
            for chip in chips(&card, "output") {
                let button = chip.downcast::<gtk::MenuButton>().unwrap();
                let mut widgets = Vec::new();
                all(
                    button.popover().unwrap().child().unwrap().upcast_ref(),
                    &mut widgets,
                );
                found |= widgets.iter().any(|w| {
                    w.downcast_ref::<gtk::Label>()
                        .is_some_and(|l| l.label() == "Remove This Output")
                });
            }
            found
        };
        assert!(!remove(&with_sinks(&[Sink::Type])));
        assert!(remove(&with_sinks(&[Sink::Type, Sink::Speak])));
    });
}

#[test]
fn every_output_in_use_leaves_no_add_chip() {
    crate::ui::on_gtk_thread(|| {
        let card = card_of(&with_sinks(&[
            Sink::Type,
            Sink::Clipboard,
            Sink::Speak,
            Sink::File {
                path: "a.md".into(),
                grant: None,
            },
        ]));
        assert_eq!(chips(&card, "add"), <[gtk4::Widget; 0]>::default());
    });
}

#[test]
fn a_setup_that_cannot_run_yet_is_left_off_the_page_not_the_store() {
    crate::ui::on_gtk_thread(|| {
        let mut graphs = Graphs::shipped();
        let mut call = Graph::new("call", "Call", vec![]);
        call.source = Source::App {
            name: "Meet".into(),
        };
        graphs.graphs.push(call);
        let (ui, _page) = installed(&graphs);
        open(&ui, Kind::Dictation);
        assert!(!cards_of(&ui, Kind::Dictation).contains(&"Call".to_owned()));
        assert!(ui.processing().graphs.iter().any(|g| g.id == "call"));
    });
}

fn cards_of(ui: &Rc<ProcessingUi>, kind: Kind) -> Vec<String> {
    let advanced = ui.advanced.borrow();
    let page = advanced.iter().find(|a| a.kind == kind).expect("open");
    let mut widgets = Vec::new();
    all(page.content.upcast_ref(), &mut widgets);
    widgets
        .iter()
        .filter(|w| w.has_css_class("heading"))
        .filter(|w| {
            std::iter::successors(w.parent(), WidgetExt::parent)
                .any(|p| p.has_css_class("graph-card"))
        })
        .filter_map(|w| {
            w.downcast_ref::<gtk::Label>()
                .map(|l| l.label().to_string())
        })
        .collect()
}

#[test]
fn the_dictation_page_says_once_that_one_setup_is_always_on() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        open(&ui, Kind::Dictation);
        let advanced = ui.advanced.borrow();
        let page = advanced.iter().find(|a| a.kind == Kind::Dictation).unwrap();
        let said = texts(page.content.upcast_ref())
            .iter()
            .filter(|t| t.contains("always on"))
            .count();
        assert!(cards_of(&ui, Kind::Dictation).len() > 1);
        assert_eq!(said, 1);
    });
}

#[test]
fn the_list_heading_is_in_title_case_like_its_siblings() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        open(&ui, Kind::Dictation);
        let advanced = ui.advanced.borrow();
        let page = advanced.iter().find(|a| a.kind == Kind::Dictation).unwrap();
        let groups = page.groups.borrow();
        let heading = groups[0].title();
        assert_eq!(heading, "Your Setups");
    });
}

fn mixed() -> Graphs {
    let mut graphs = Graphs::shipped();
    for (name, kind) in [("Subs", Kind::Captions), ("Files", Kind::File)] {
        let mut other = Graph::new(name, name, vec![]);
        other.kind = kind;
        graphs.graphs.push(other);
    }
    graphs
}

#[test]
fn a_kinds_setups_page_holds_only_that_kinds_cards() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&mixed());
        open(&ui, Kind::Captions);
        assert_eq!(cards_of(&ui, Kind::Captions), ["Subs"]);
        open(&ui, Kind::File);
        assert_eq!(cards_of(&ui, Kind::File), ["Files"]);
        open(&ui, Kind::Dictation);
        let dictation = cards_of(&ui, Kind::Dictation);
        assert!(!dictation.is_empty() && !dictation.contains(&"Subs".to_owned()));
        assert!(!dictation.contains(&"Files".to_owned()));
    });
}

#[test]
fn a_new_setup_takes_the_kind_of_the_page_it_was_added_on() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        ui.add_graph(Kind::Captions);
        ui.add_graph(Kind::File);
        let made: Vec<_> = ui
            .processing()
            .graphs
            .iter()
            .map(|g| (g.kind, g.source.clone()))
            .collect();
        assert!(made.contains(&(
            Kind::Captions,
            Source::App {
                name: "Firefox".into()
            }
        )));
        assert!(made.contains(&(Kind::File, Source::File)));
    });
}

fn running(node: AudioNode) -> AudioNode {
    AudioNode {
        running: true,
        ..node
    }
}

/// A setup made from scratch on the Captions tab, as the page makes
/// it: with `audio` for the catalog and the two models of `Switches`.
fn scratch_captions(audio: Vec<AudioNode>) -> Graph {
    let (ui, _hub, _asked) = with_switches();
    ui.set_source_catalog(Rc::new(FakeNodes(Some(audio))));
    ui.add_graph(Kind::Captions);
    ui.processing()
        .graphs
        .into_iter()
        .find(|g| g.kind == Kind::Captions)
        .expect("the new setup")
}

#[test]
fn a_captions_setup_made_from_scratch_can_run_as_created() {
    crate::ui::on_gtk_thread(|| {
        let made = scratch_captions(vec![running(fake_node(
            NodeKind::App,
            "",
            "Firefox",
            "Meet",
        ))]);
        assert_eq!(
            made.source,
            Source::App {
                name: "Firefox".into()
            }
        );
        assert_eq!(made.model.snap.as_deref(), Some("myna-parakeet"));
        assert_eq!(
            made.outputs,
            [Output {
                sink: Sink::Captions,
                steps: Vec::new()
            }]
        );
    });
}

#[test]
fn a_captions_card_has_a_switch_and_is_not_greyed() {
    crate::ui::on_gtk_thread(|| {
        let mut graph = with_sinks(&[Sink::Captions]);
        graph.kind = Kind::Captions;
        let card = card_of(&graph);
        let mut widgets = Vec::new();
        all(card.upcast_ref(), &mut widgets);
        assert!(widgets.iter().any(ObjectExt::is::<gtk::Switch>));
        assert!(
            !texts(card.upcast_ref())
                .iter()
                .any(|t| t.contains("not run yet"))
        );
    });
}

#[test]
fn a_source_chip_says_what_it_is_in_a_tooltip() {
    crate::ui::on_gtk_thread(|| {
        let (_ui, card) = source_card(Kind::Captions, Source::DefaultMic, Some(audio()));
        assert_eq!(
            source_chip_of(&card).tooltip_text().as_deref(),
            Some("Where the audio comes from")
        );
    });
}

fn button_labelled(root: &gtk::Widget, label: &str) -> gtk::Button {
    let mut widgets = Vec::new();
    all(root, &mut widgets);
    widgets
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| {
            let mut inside = Vec::new();
            all(b.upcast_ref(), &mut inside);
            inside.iter().any(|w| {
                w.downcast_ref::<gtk::Label>()
                    .is_some_and(|l| l.label() == label)
            })
        })
        .unwrap_or_else(|| panic!("a {label} button"))
}

#[test]
fn the_model_menu_manages_speech_models_at_their_category() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub) = crate::plugins_ui::tests::with_hub();
        let popover = gtk::Popover::new();
        let list = model_list(&ui, "dictation", None, &popover);
        button_labelled(list.upcast_ref(), "Manage Speech Models").emit_clicked();
        let headings = crate::plugins_ui::tests::headings(&ui);
        assert_eq!(headings[0], "Speech Models");
        assert!(headings.contains(&"Text plugins".to_owned()));
    });
}

#[test]
fn the_steps_menu_manages_plugins_at_the_category_of_its_step() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub) = crate::plugins_ui::tests::with_hub();
        let mut graph = Graph::new("g", "Mine", vec![]);
        graph.steps.push(GraphStep::new("text.cleanup"));
        let card = card(&ui, &graph, &[], false);
        let steps = chips(&card, "step")
            .remove(0)
            .downcast::<gtk::MenuButton>()
            .unwrap();
        let list = steps.popover().expect("a menu").child().unwrap();
        button_labelled(&list, "Manage Plugins").emit_clicked();
        assert_eq!(crate::plugins_ui::tests::headings(&ui)[0], "Text plugins");
    });
}

#[test]
fn the_steps_menu_still_edits_the_steps() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub) = crate::plugins_ui::tests::with_hub();
        let mut graph = Graph::new("g", "Mine", vec![]);
        graph.steps.push(GraphStep::new("text.cleanup"));
        let card = card(&ui, &graph, &[], false);
        let steps = chips(&card, "step")
            .remove(0)
            .downcast::<gtk::MenuButton>()
            .unwrap();
        let list = steps.popover().expect("a menu").child().unwrap();
        drop(button_labelled(&list, "Edit Steps"));
    });
}

fn file_setup() -> Graph {
    let mut graph = Graph::new("files", "Files", vec![]);
    graph.kind = Kind::File;
    graph.source = Source::File;
    graph
}

#[test]
fn a_file_card_has_a_choose_button_and_no_trigger_or_source_chip() {
    crate::ui::on_gtk_thread(|| {
        let card = card_of(&file_setup());
        let mut widgets = Vec::new();
        all(card.upcast_ref(), &mut widgets);
        assert!(!widgets.iter().any(|w| w.has_css_class("trigger")));
        assert!(!widgets.iter().any(|w| w.has_css_class("source")));
        assert!(widgets.iter().any(|w| w.has_css_class("choose")));
        drop(button_labelled(card.upcast_ref(), "Choose File\u{2026}"));
        let shown: Vec<String> = widgets
            .iter()
            .filter_map(|w| {
                w.downcast_ref::<gtk::Label>()
                    .map(|l| l.label().to_string())
            })
            .collect();
        assert!(!shown.iter().any(|t| t == "Opened with Myna"), "{shown:?}");
        assert!(
            !shown.iter().any(|t| t == "The file you chose"),
            "{shown:?}"
        );
    });
}

use crate::sources::SourceCatalog;
use myna_audio::{AudioNode, NodeKind};

struct FakeNodes(Option<Vec<AudioNode>>);

impl SourceCatalog for FakeNodes {
    fn nodes(&self) -> Option<Vec<AudioNode>> {
        self.0.clone()
    }
}

fn fake_node(kind: NodeKind, name: &str, title: &str, media: &str) -> AudioNode {
    AudioNode {
        serial: 1,
        kind,
        name: name.into(),
        title: title.into(),
        media: media.into(),
        running: false,
    }
}

fn audio() -> Vec<AudioNode> {
    vec![
        fake_node(NodeKind::Mic, "alsa_input.usb-headset", "Headset", ""),
        fake_node(NodeKind::App, "", "Firefox", "Meet"),
    ]
}

/// The card of a setup of `kind` storing `source`, in a store that
/// holds it, with `audio` for the catalog.
fn source_card(
    kind: Kind,
    source: Source,
    audio: Option<Vec<AudioNode>>,
) -> (Rc<ProcessingUi>, gtk::Box) {
    let mut graph = Graph::new("s", "Setup", vec![]);
    graph.kind = kind;
    graph.source = source;
    let mut graphs = Graphs::shipped();
    graphs.graphs.push(graph.clone());
    let (ui, _page) = installed(&graphs);
    ui.set_source_catalog(Rc::new(FakeNodes(audio)));
    let card = card(&ui, &graph, &[], false);
    (ui, card)
}

fn source_chip_of(card: &gtk::Box) -> gtk::MenuButton {
    chips(card, "source").remove(0).downcast().unwrap()
}

fn texts(root: &gtk::Widget) -> Vec<String> {
    let mut widgets = Vec::new();
    all(root, &mut widgets);
    widgets
        .iter()
        .filter_map(|w| {
            w.downcast_ref::<gtk::Label>()
                .map(|l| l.label().to_string())
        })
        .collect()
}

#[test]
fn a_captions_source_menu_lists_applications_only() {
    crate::ui::on_gtk_thread(|| {
        let (_ui, card) = source_card(Kind::Captions, Source::DefaultMic, Some(audio()));
        let menu = source_chip_of(&card).popover().unwrap().child().unwrap();
        let shown = texts(&menu);
        assert!(!shown.iter().any(|t| t == "Headset"), "{shown:?}");
        for want in ["Applications", "Firefox"] {
            assert!(shown.iter().any(|t| t == want), "{want} in {shown:?}");
        }
        for not in ["Outputs", "Speakers output", "Microphones", "Meet"] {
            assert!(!shown.iter().any(|t| t == not), "{not} in {shown:?}");
        }
        assert!(!shown.iter().any(|t| t.contains("come with captions")));
    });
}

#[test]
fn a_captions_output_menu_offers_only_what_captions_do() {
    crate::ui::on_gtk_thread(|| {
        let mut graph = Graph::new("s", "Setup", vec![]);
        graph.kind = Kind::Captions;
        graph.outputs = vec![
            Output {
                sink: Sink::Captions,
                steps: vec![],
            },
            Output {
                sink: Sink::Clipboard,
                steps: vec![],
            },
        ];
        let mut graphs = Graphs::shipped();
        graphs.graphs.push(graph.clone());
        let (ui, _page) = installed(&graphs);
        let popover = gtk::Popover::new();
        let menu = sink_menu(&ui, &graph, Some(0), &popover);
        let shown = texts(menu.upcast_ref());
        for want in ["Captions on screen", "Read aloud", "Save to a New File…"] {
            assert!(shown.iter().any(|t| t == want), "{want} in {shown:?}");
        }
        for not in ["Type into the app", "Copy to the clipboard"] {
            assert!(!shown.iter().any(|t| t == not), "{not} in {shown:?}");
        }
        assert!(shown.iter().any(|t| t.contains("saved to a file")));
    });
}

fn dictation_sink_menu(clipboard: Result<(), graphs_view::ClipboardWhy>) -> Vec<String> {
    let graph = Graph::new("d", "Mine", vec![]);
    let mut graphs = Graphs::shipped();
    graphs.graphs.push(graph.clone());
    let (ui, _page) = installed(&graphs);
    let popover = gtk::Popover::new();
    texts(sink_menu_with(&ui, &graph, None, &popover, clipboard).upcast_ref())
}

#[test]
fn the_dictation_menu_has_no_note_that_talks_of_later() {
    crate::ui::on_gtk_thread(|| {
        let shown = dictation_sink_menu(Err(graphs_view::ClipboardWhy::Extension));
        assert!(!shown.iter().any(|t| t.contains("come later")), "{shown:?}");
        assert!(!shown.iter().any(|t| t == "Turn On"), "{shown:?}");
    });
}

#[test]
fn a_greyed_clipboard_row_offers_to_turn_its_owner_on() {
    use graphs_view::ClipboardWhy::{Desktop, Extension, StatusSurface};
    crate::ui::on_gtk_thread(|| {
        for why in [Extension, StatusSurface] {
            let shown = dictation_sink_menu(Err(why));
            assert!(
                shown.iter().any(|t| t == "Turn On Copying"),
                "{why:?}: {shown:?}"
            );
        }
        for clipboard in [Ok(()), Err(Desktop)] {
            let shown = dictation_sink_menu(clipboard);
            assert!(!shown.iter().any(|t| t == "Turn On Copying"), "{shown:?}");
        }
    });
}

#[test]
fn a_captions_card_has_no_trigger_chip_and_a_dictation_card_keeps_its() {
    crate::ui::on_gtk_thread(|| {
        let (_ui, card) = source_card(Kind::Captions, Source::DefaultMic, Some(audio()));
        assert!(!texts(card.upcast_ref()).contains(&"While on".to_owned()));
        let (_ui, card) = source_card(Kind::Dictation, Source::DefaultMic, Some(audio()));
        assert!(texts(card.upcast_ref()).contains(&"Shortcut".to_owned()));
    });
}

#[test]
fn a_dictation_source_menu_lists_only_microphones() {
    crate::ui::on_gtk_thread(|| {
        let (_ui, card) = source_card(Kind::Dictation, Source::DefaultMic, Some(audio()));
        let chip = source_chip_of(&card);
        assert!(texts(chip.upcast_ref()).contains(&"Microphone".to_owned()));
        let shown = texts(&chip.popover().unwrap().child().unwrap());
        assert!(shown.iter().any(|t| t == "Headset"), "{shown:?}");
        for not in ["Applications", "Firefox"] {
            assert!(!shown.iter().any(|t| t == not), "{not} in {shown:?}");
        }
        assert!(!shown.iter().any(|t| t.contains("come with captions")));
    });
}

#[test]
fn picking_a_source_writes_it_to_that_setup_only() {
    crate::ui::on_gtk_thread(|| {
        let (ui, card) = source_card(Kind::Captions, Source::DefaultMic, Some(audio()));
        let menu = source_chip_of(&card).popover().unwrap().child().unwrap();
        button_labelled(&menu, "Firefox").emit_clicked();
        let stored = ui.processing();
        assert_eq!(
            stored.graph("s").unwrap().source,
            Source::App {
                name: "Firefox".into()
            }
        );
        let others: Vec<_> = stored.graphs.iter().filter(|g| g.id != "s").collect();
        assert!(others.iter().all(|g| g.source == Source::DefaultMic));
    });
}

#[test]
fn a_gone_source_keeps_its_name_on_the_chip_and_says_not_connected_in_the_tooltip() {
    crate::ui::on_gtk_thread(|| {
        let zoom = Source::App {
            name: "Zoom".into(),
        };
        let (_ui, card) = source_card(Kind::Captions, zoom, Some(audio()));
        let chip = source_chip_of(&card);
        let shown = texts(chip.upcast_ref());
        assert_eq!(shown.first().map(String::as_str), Some("Zoom"), "{shown:?}");
        assert_eq!(chip.tooltip_text().as_deref(), Some("Not connected"));
        let menu = texts(&chip.popover().unwrap().child().unwrap());
        assert!(menu.iter().any(|t| t == "Zoom"), "{menu:?}");
    });
}

#[test]
fn a_source_is_not_called_gone_when_the_sound_server_cannot_be_asked() {
    crate::ui::on_gtk_thread(|| {
        let zoom = Source::App {
            name: "Zoom".into(),
        };
        let (_ui, card) = source_card(Kind::Captions, zoom, None);
        let shown = texts(source_chip_of(&card).upcast_ref());
        assert!(shown.contains(&"Zoom".to_owned()), "{shown:?}");
        assert!(!shown.contains(&"Not connected".to_owned()));
    });
}

#[test]
fn a_dictation_card_keeps_its_trigger_and_source_chips() {
    crate::ui::on_gtk_thread(|| {
        let card = card_of(&Graph::new("d", "Mine", vec![]));
        assert_eq!(chips(&card, "trigger").len(), 1);
        assert_eq!(chips(&card, "source").len(), 1);
        let mut widgets = Vec::new();
        all(card.upcast_ref(), &mut widgets);
        assert!(!widgets.iter().any(|w| w.has_css_class("choose")));
    });
}

/// Two models, Parakeet connected and Myna's; what is asked of them
/// is recorded as "switch <snap>" or "connect <snap>".
struct Switches(Rc<RefCell<Vec<String>>>, bool);

impl crate::processing_ui::ModelHub for Switches {
    fn choices(&self) -> Vec<crate::processing_ui::ModelChoice> {
        [("myna-parakeet", true), ("myna-whisper", false)]
            .into_iter()
            .map(|(snap, on)| crate::processing_ui::ModelChoice {
                snap: snap.into(),
                name: snap.into(),
                connected: on,
                in_use: on && self.1,
                switching: false,
                installing: None,
                best: on.then(|| "Best for English".to_owned()),
            })
            .collect()
    }
    fn switch_to(&self, snap: &str) {
        self.0.borrow_mut().push(format!("switch {snap}"));
    }
    fn connect(&self, snap: &str) {
        self.0.borrow_mut().push(format!("connect {snap}"));
    }
    fn speech_models(&self, _ask: crate::backend_ui::AskRemove) -> Option<crate::ui::SpeechModels> {
        None
    }
    fn hint(&self) -> Option<String> {
        None
    }
}

fn with_switches() -> (Rc<ProcessingUi>, Rc<Switches>, Rc<RefCell<Vec<String>>>) {
    let mut graphs = Graphs::shipped();
    graphs.graphs.push(file_setup());
    let (ui, _page) = installed(&graphs);
    let switched = Rc::default();
    let hub = Rc::new(Switches(Rc::clone(&switched), true));
    let weak = Rc::downgrade(&hub);
    ui.set_model_hub(weak);
    (ui, hub, switched)
}

fn models_of(ui: &ProcessingUi) -> Vec<(String, Option<String>)> {
    ui.processing()
        .graphs
        .iter()
        .map(|g| (g.id.clone(), g.model.snap.clone()))
        .collect()
}

/// Several models run side by side: a file setup's pick is its own,
/// connected beside Myna's, which dictation keeps.
#[test]
fn picking_a_model_on_a_file_setup_connects_it_beside_and_changes_only_that_setup() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, asked) = with_switches();
        let before = models_of(&ui);
        pick_model(&ui, "files", "myna-whisper", false);
        let after = models_of(&ui);
        for ((id, was), (_, now)) in before.iter().zip(&after) {
            if id == "files" {
                assert_eq!(now.as_deref(), Some("myna-whisper"));
            } else {
                assert_eq!(was, now, "{id} must keep its model");
            }
        }
        assert_eq!(*asked.borrow(), ["connect myna-whisper"]);
    });
}

#[test]
fn picking_a_connected_model_on_a_file_setup_connects_nothing() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, asked) = with_switches();
        pick_model(&ui, "files", "myna-parakeet", true);
        assert!(asked.borrow().is_empty());
        let stored = models_of(&ui);
        assert!(stored.contains(&("files".into(), Some("myna-parakeet".into()))));
    });
}

#[test]
fn picking_a_model_on_a_dictation_setup_names_it_on_that_setup_only() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, asked) = with_switches();
        let before = models_of(&ui);
        pick_model(&ui, "clean-and-tidy", "myna-whisper", false);
        for ((id, was), (_, now)) in before.iter().zip(models_of(&ui)) {
            if id == "clean-and-tidy" {
                assert_eq!(now.as_deref(), Some("myna-whisper"));
            } else {
                assert_eq!(*was, now, "{id} must keep following Myna's model");
            }
        }
        assert_eq!(*asked.borrow(), ["connect myna-whisper"]);
    });
}

#[test]
fn choosing_the_shared_model_takes_the_setup_s_own_back() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, asked) = with_switches();
        pick_model(&ui, "clean-and-tidy", "myna-whisper", false);
        use_shared_model(&ui, "clean-and-tidy");
        let now = models_of(&ui);
        assert!(now.contains(&("clean-and-tidy".into(), None)));
        assert_eq!(*asked.borrow(), ["connect myna-whisper"]);
    });
}

fn radios(root: &gtk::Widget) -> Vec<gtk::CheckButton> {
    let mut widgets = Vec::new();
    all(root, &mut widgets);
    widgets
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::CheckButton>().ok())
        .collect()
}

#[test]
fn the_model_menu_says_which_model_a_setup_without_its_own_uses() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, _asked) = with_switches();
        let popover = gtk::Popover::new();
        let list = model_list(&ui, "clean-and-tidy", None, &popover);
        let rows = radios(list.upcast_ref());
        let labels: Vec<_> = rows
            .iter()
            .map(|r| (r.label().unwrap_or_default().to_string(), r.is_active()))
            .collect();
        assert_eq!(
            labels,
            [
                ("Same as everyone (myna-parakeet)".to_owned(), true),
                ("myna-whisper".to_owned(), false),
            ]
        );
    });
}

#[test]
fn captions_grey_whisper_with_its_reason_and_dictation_picks_it() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, _asked) = with_switches();
        ui.add_graph(Kind::Captions);
        let id = ui
            .processing()
            .graphs
            .into_iter()
            .find(|g| g.kind == Kind::Captions)
            .expect("the new setup")
            .id;
        let shown = |id: &str| -> (Vec<(String, bool)>, Vec<String>) {
            let list = model_list(&ui, id, None, &gtk::Popover::new());
            let rows = radios(list.upcast_ref())
                .iter()
                .filter(|r| r.is_visible())
                .map(|r| (r.label().unwrap_or_default().to_string(), r.is_sensitive()))
                .collect();
            let mut widgets = Vec::new();
            all(list.upcast_ref(), &mut widgets);
            let says = widgets
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Label>().ok())
                .map(|l| l.label().to_string())
                .filter(|text| text == "Writes only after a pause")
                .collect();
            (rows, says)
        };
        let (rows, says) = shown(&id);
        assert_eq!(
            rows,
            [
                ("Same as everyone (myna-parakeet)".to_owned(), true),
                ("myna-whisper".to_owned(), false),
            ]
        );
        assert_eq!(says, ["Writes only after a pause"]);
        let (rows, says) = shown("clean-and-tidy");
        assert_eq!(rows.last(), Some(&("myna-whisper".to_owned(), true)));
        assert_eq!(says, <[String; 0]>::default());
    });
}

/// `FunASR` in use beside Parakeet.
struct FunAsrInUse;

impl crate::processing_ui::ModelHub for FunAsrInUse {
    fn choices(&self) -> Vec<crate::processing_ui::ModelChoice> {
        [("myna-funasr", true), ("myna-parakeet", false)]
            .into_iter()
            .map(|(snap, on)| crate::processing_ui::ModelChoice {
                snap: snap.into(),
                name: snap.into(),
                connected: true,
                in_use: on,
                switching: false,
                installing: None,
                best: None,
            })
            .collect()
    }
    fn switch_to(&self, _snap: &str) {}
    fn connect(&self, _snap: &str) {}
    fn speech_models(&self, _ask: crate::backend_ui::AskRemove) -> Option<crate::ui::SpeechModels> {
        None
    }
    fn hint(&self) -> Option<String> {
        None
    }
}

#[test]
fn the_model_menu_says_funasr_cannot_run_on_english_and_not_on_chinese() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, _asked) = with_switches();
        let hub = Rc::new(FunAsrInUse);
        let shared: Rc<dyn crate::processing_ui::ModelHub> = Rc::<FunAsrInUse>::clone(&hub);
        let weak = Rc::downgrade(&shared);
        ui.set_model_hub(weak);
        let says = |language: &str, own: Option<&str>| -> Vec<String> {
            ui.settings.set_string("language", language).unwrap();
            let list = model_list(&ui, "clean-and-tidy", own, &gtk::Popover::new());
            texts(list.upcast_ref())
                .into_iter()
                .filter(|t| t.starts_with("Cannot run on"))
                .collect()
        };
        // Followed, it is the row of the model everyone uses.
        assert_eq!(says("en", None), ["Cannot run on English"]);
        // Pinned, its own row says it too.
        assert_eq!(
            says("en", Some("myna-funasr")),
            ["Cannot run on English"; 2]
        );
        // Chinese is FunASR's; it is Parakeet's row that cannot run on it.
        assert_eq!(says("zh", None), ["Cannot run on 中文"]);
        assert_eq!(says("zh", Some("myna-funasr")), ["Cannot run on 中文"]);
    });
}

#[test]
fn the_model_menu_fits_a_narrow_window_at_large_text() {
    use crate::processing_ui::tests::{NARROW, NarrowWindow};
    crate::ui::on_gtk_thread(|| {
        let window = NarrowWindow::large_text();
        let (ui, _hub, _asked) = with_switches();
        let popover = gtk::Popover::new();
        let list = model_list(&ui, "clean-and-tidy", None, &popover);
        // The popover has a few pixels of margin on each side.
        let (min, wide) = window.needs(&list, list.upcast_ref());
        assert!(min <= NARROW - 24, "the menu needs {min} px: {wide:#?}");
    });
}

#[test]
fn the_model_menu_marks_a_setup_s_own_model_instead_of_the_shared_one() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, _asked) = with_switches();
        let popover = gtk::Popover::new();
        let list = model_list(&ui, "clean-and-tidy", Some("myna-whisper"), &popover);
        let on: Vec<_> = radios(list.upcast_ref())
            .iter()
            .filter(|r| r.is_active())
            .map(|r| r.label().unwrap_or_default().to_string())
            .collect();
        assert_eq!(on, ["myna-whisper"]);
    });
}

#[test]
fn with_nothing_connected_the_menu_checks_the_model_the_chip_shows() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, _asked) = with_switches();
        let hub = Rc::new(Switches(Rc::default(), false));
        let weak = Rc::downgrade(&hub);
        ui.set_model_hub(weak);
        let checked = |ui: &Rc<ProcessingUi>| -> Vec<String> {
            let list = model_list(ui, "clean-and-tidy", None, &gtk::Popover::new());
            radios(list.upcast_ref())
                .iter()
                .filter(|r| r.is_active())
                .map(|r| r.label().unwrap_or_default().to_string())
                .collect()
        };
        let chip = |ui: &Rc<ProcessingUi>| {
            let graph = ui.processing().graph("clean-and-tidy").unwrap().clone();
            model_name(model_snap(ui, &graph, &ui.models.borrow()).as_deref())
        };
        assert_eq!(chip(&ui), "No speech model");
        assert_eq!(checked(&ui), ["Same as everyone (No speech model)"]);
        *ui.models.borrow_mut() = vec!["myna-parakeet".to_owned()];
        assert_eq!(chip(&ui), "Parakeet");
        assert_eq!(checked(&ui), ["myna-parakeet"]);
    });
}

fn pills(list: &gtk::Box) -> Vec<gtk::Label> {
    let mut widgets = Vec::new();
    all(list.upcast_ref(), &mut widgets);
    widgets
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Label>().ok())
        .filter(|l| l.has_css_class("recommended-pill"))
        .collect()
}

#[test]
fn the_best_pill_shows_once_on_one_line_beside_the_shared_model() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, _asked) = with_switches();
        let list = model_list(&ui, "clean-and-tidy", None, &gtk::Popover::new());
        let pills = pills(&list);
        assert_eq!(pills.len(), 1, "the shared model is not listed twice");
        assert!(!pills[0].wraps(), "a pill never breaks over two lines");
        assert_eq!(pills[0].label(), "Best for English");
    });
}

#[test]
fn a_setup_following_the_shared_model_can_pin_it_once_it_names_one() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, _asked) = with_switches();
        let list = model_list(
            &ui,
            "clean-and-tidy",
            Some("myna-whisper"),
            &gtk::Popover::new(),
        );
        let labels: Vec<_> = radios(list.upcast_ref())
            .iter()
            .map(|r| r.label().unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            labels,
            [
                "Same as everyone (myna-parakeet)",
                "myna-parakeet",
                "myna-whisper"
            ]
        );
    });
}

#[test]
fn the_shared_model_is_changed_from_its_own_list_in_the_menu() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, asked) = with_switches();
        let popover = gtk::Popover::new();
        let list = model_list(&ui, "clean-and-tidy", None, &popover);
        button_labelled(list.upcast_ref(), "Change the Shared Model").emit_clicked();
        let shared = popover.child().expect("the shared list replaces the menu");
        let rows = radios(&shared);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].is_active());
        rows[1].set_active(true);
        assert_eq!(*asked.borrow(), ["switch myna-whisper"]);
        assert!(
            !models_of(&ui)
                .iter()
                .any(|(_, snap)| snap.as_deref() == Some("myna-whisper"))
        );
    });
}

#[test]
fn a_dictation_setup_naming_its_own_model_keeps_it_beside_myna_s() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _hub, asked) = with_switches();
        pick_model(&ui, "clean-and-tidy", "myna-whisper", false);
        let mine = ("clean-and-tidy".into(), Some("myna-whisper".into()));
        assert!(models_of(&ui).contains(&mine));
        assert_eq!(*asked.borrow(), ["connect myna-whisper"]);
    });
}
