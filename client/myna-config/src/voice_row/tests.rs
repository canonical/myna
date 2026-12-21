use super::*;
use myna_graphs::graphs::presets;

fn voices() -> Vec<Voice> {
    parse(Some(
        r#"[{"id":"es_ES-davefx-medium","language":"es-ES","name":"Davefx"},
                {"id":"en_US-norman-medium","language":"en-US","name":"Norman"}]"#,
    ))
}

fn interpreter() -> Graph {
    speaking("es")
}

/// The Interpreter reading aloud in `to`.
fn speaking(to: &str) -> Graph {
    let mut graph = presets().remove(3);
    graph.outputs[1].steps[0]
        .params
        .insert("to".into(), to.into());
    graph
}

#[test]
fn the_shipped_interpreter_reads_french_which_no_installed_voice_reads() {
    let (offered, _) = choices(&presets().remove(3), &voices(), "en");
    assert_eq!(offered.len(), 1, "Automatic alone: the row says why");
}

#[test]
fn a_setup_with_no_translation_reads_the_language_that_reaches_it() {
    let mut graph = interpreter();
    graph.outputs[1].steps.clear();
    let (offered, _) = choices(&graph, &voices(), "en");
    let words: Vec<_> = offered.iter().map(|(_, w)| w.as_str()).collect();
    assert_eq!(words, ["Automatic", "Norman (en-US)"]);
    graph.outputs[1].steps = speaking("es").outputs[1].steps.clone();
    graph.outputs[1].steps[0].on = false;
    assert_eq!(choices(&graph, &voices(), "en").0.len(), 2, "off: English");
}

#[test]
fn only_voices_of_the_translation_are_offered() {
    let (offered, selected) = choices(&interpreter(), &voices(), "en");
    let words: Vec<_> = offered.iter().map(|(_, w)| w.as_str()).collect();
    assert_eq!(words, ["Automatic", "Davefx (es-ES)"]);
    assert_eq!(selected, 0);
}

#[test]
fn the_stored_voice_is_selected_and_one_that_cannot_read_is_not() {
    let mut graph = interpreter();
    graph.voice = Some("es_ES-davefx-medium".into());
    assert_eq!(choices(&graph, &voices(), "").1, 1);
    graph.voice = Some("en_US-norman-medium".into());
    assert_eq!(choices(&graph, &voices(), "").1, 0);
    graph.outputs[1].steps.clear();
    let (offered, selected) = choices(&graph, &voices(), "");
    assert_eq!(offered.len(), 3, "no language known: all of them");
    assert_eq!(offered[selected].0.as_deref(), Some("en_US-norman-medium"));
    assert_eq!(choices(&graph, &voices(), "es").0.len(), 2);
}

/// The row's subtitle and, clicked, what its one button asked for.
fn missing(ui: &Rc<ProcessingUi>, graph: &Graph) -> (String, Option<(String, Action)>) {
    let row = row(ui, graph)
        .and_then(|r| r.downcast::<adw::ActionRow>().ok())
        .expect("a row saying what is missing");
    let mut inside = Vec::new();
    crate::processing_ui::tests::all(row.upcast_ref(), &mut inside);
    let button = inside
        .into_iter()
        .find_map(|w| w.downcast::<gtk::Button>().ok());
    if let Some(button) = &button {
        button.emit_clicked();
    }
    let asked = ui.requested.borrow_mut().pop();
    (row.subtitle().unwrap_or_default().to_string(), asked)
}

fn stands(ui: &ProcessingUi, installed: bool, connected: bool) {
    let standing = myna_control::text_install::Standing {
        installed,
        connected,
        network: false,
    };
    ui.standings
        .borrow_mut()
        .insert(voices::SNAP.into(), standing);
}

#[test]
fn a_voice_fix_waits_its_turn_and_the_row_says_so() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) =
            crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
        *ui.busy.borrow_mut() = Some("myna-text".into());
        let (_, asked) = missing(&ui, &interpreter());
        assert_eq!(asked, None, "not started meanwhile");
        assert!(ui.queued_for(voices::SNAP), "the press is kept");
        let row = row(&ui, &interpreter()).expect("the row stays");
        assert_eq!(
            crate::processing_ui::tests::waiting_notes(row.upcast_ref()),
            1
        );
        let mut inside = Vec::new();
        crate::processing_ui::tests::all(row.upcast_ref(), &mut inside);
        assert!(
            !inside.iter().any(ObjectExt::is::<gtk::Button>),
            "no button"
        );
    });
}

#[test]
fn with_no_voice_the_row_says_why_and_offers_the_fix() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) =
            crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
        let install = |c: &str| Some((voices::SNAP.to_owned(), Action::Install(vec![c.into()])));
        assert_eq!(
            missing(&ui, &interpreter()),
            (
                "No voice is installed".into(),
                install("voice-es-es-davefx")
            )
        );
        stands(&ui, true, false);
        assert_eq!(
            missing(&ui, &interpreter()),
            (
                "Voices are installed, but Myna is not connected to them".into(),
                Some((voices::SNAP.to_owned(), Action::Install(Vec::new())))
            )
        );
        stands(&ui, true, true);
        assert_eq!(
            missing(&ui, &interpreter()),
            (
                "No voice for this language is installed".into(),
                install("voice-es-es-davefx")
            )
        );
        let japanese = speaking("ja");
        assert_eq!(
            missing(&ui, &japanese),
            ("No voice reads this language yet".into(), None)
        );
    });
}

#[test]
fn an_unreadable_property_offers_nothing() {
    assert_eq!(parse(Some("[")), <[Voice; 0]>::default());
    assert_eq!(parse(None), <[Voice; 0]>::default());
}
