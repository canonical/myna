//! The Voice row of a setup that reads aloud: Automatic, or one of the
//! installed voices (the daemon's `Voices`). With none for its language it
//! says why and offers the fix: install the voice snap, connect it, or add
//! the language's voice to it.

use std::rc::Rc;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use myna_core::voice_wire::Voice;
use myna_graphs::graphs::{Graph, Sink};

use crate::graphs_ui;
use crate::processing_ui::{Action, ProcessingUi};
use myna_control::voices::{self, Missing};

/// What the property holds, or nothing when it is absent or unreadable.
pub(crate) fn parse(json: Option<&str>) -> Vec<Voice> {
    json.and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

/// The language `graph` reads aloud in: what reaches its Read aloud output
/// after the output's own steps, which is `left`, the language the graph's
/// own steps leave, unless one of them translates.
fn language(graph: &Graph, left: &str) -> Option<String> {
    let speak = graph.outputs.iter().find(|o| o.sink == Sink::Speak)?;
    let to = speak
        .steps
        .iter()
        .filter(|step| step.on)
        .rev()
        .find_map(|step| step.params.get("to"));
    let tag = to.map_or(left, String::as_str);
    let bare = tag.split(['-', '_']).next().unwrap_or_default();
    (!bare.is_empty()).then(|| bare.to_owned())
}

/// The choices as (voice id, words), Automatic first, and which is chosen.
/// A voice that is not installed, or reads another language, shows as
/// Automatic, which is what happens to it.
pub(crate) fn choices(
    graph: &Graph,
    voices: &[Voice],
    left: &str,
) -> (Vec<(Option<String>, String)>, usize) {
    let language = language(graph, left);
    let mut fitting: Vec<&Voice> = voices
        .iter()
        .filter(|v| language.as_deref().is_none_or(|l| v.reads(l)))
        .collect();
    fitting.sort_by(|a, b| a.id.cmp(&b.id));
    let mut choices = vec![(None, gettextrs::gettext("Automatic"))];
    choices.extend(
        fitting
            .iter()
            .map(|v| (Some(v.id.clone()), format!("{} ({})", v.name, v.language))),
    );
    let selected = choices
        .iter()
        .position(|(id, _)| *id == graph.voice)
        .unwrap_or(0);
    (choices, selected)
}

/// The language the graph's own steps leave, which its Read aloud output's
/// own steps start from.
fn left(ui: &Rc<ProcessingUi>, graph: &Graph) -> String {
    if !graph.language.is_empty() {
        return graph.language.clone();
    }
    myna_control::graph_edit::left_in(graph, &ui.dictated(), &ui.world()).to_string()
}

/// The row for `graph`; none when it reads nothing aloud.
pub(crate) fn row(ui: &Rc<ProcessingUi>, graph: &Graph) -> Option<adw::PreferencesRow> {
    graph.outputs.iter().find(|o| o.sink == Sink::Speak)?;
    let (choices, selected) = choices(graph, &ui.voices.borrow(), &left(ui, graph));
    let title = gettextrs::gettext("Voice");
    if choices.len() == 1 {
        return Some(missing_row(ui, graph, &title).upcast());
    }
    let labels: Vec<&str> = choices.iter().map(|(_, words)| words.as_str()).collect();
    let combo = adw::ComboRow::builder()
        .title(&title)
        .model(&gtk::StringList::new(&labels))
        .selected(u32::try_from(selected).unwrap_or(0))
        .use_markup(false)
        .build();
    combo.set_widget_name("voice");
    crate::step_list_view::keep_value_whole(&combo, crate::step_list_view::large_text());
    crate::step_list_view::nest(&combo);
    let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
    let ids: Vec<Option<String>> = choices.into_iter().map(|(id, _)| id).collect();
    combo.connect_selected_notify(move |combo| {
        let chosen = usize::try_from(combo.selected())
            .ok()
            .and_then(|i| ids.get(i))
            .cloned()
            .flatten();
        if let Some(ui) = ui.upgrade() {
            graphs_ui::change(&ui, &id, |g| g.voice = chosen);
        }
    });
    Some(combo.upcast())
}

/// The row of a setup no installed voice reads for: why, and the one
/// button that fixes it, installing the voice snap with the language's
/// voice, connecting it, or adding the voice to it.
fn missing_row(ui: &Rc<ProcessingUi>, graph: &Graph, title: &str) -> adw::ActionRow {
    let language = language(graph, &left(ui, graph)).unwrap_or_default();
    let standing = ui
        .standings
        .borrow()
        .get(voices::SNAP)
        .copied()
        .unwrap_or_default();
    let (subtitle, fix) = match voices::missing(standing, Some(&language)) {
        Missing::NoSnap(offer) => (
            gettextrs::gettext("No voice is installed"),
            offer.map(|o| (gettextrs::gettext("Install"), vec![o.component.to_owned()])),
        ),
        Missing::NotConnected => (
            gettextrs::gettext("Voices are installed, but Myna is not connected to them"),
            Some((gettextrs::gettext("Connect"), Vec::new())),
        ),
        Missing::NoVoice(offer) => (
            gettextrs::gettext("No voice for this language is installed"),
            offer.map(|o| (gettextrs::gettext("Install"), vec![o.component.to_owned()])),
        ),
    };
    let subtitle = match &fix {
        Some(_) => subtitle,
        None => gettextrs::gettext("No voice reads this language yet"),
    };
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(&subtitle)
        .subtitle_lines(0)
        .use_markup(false)
        .build();
    row.set_widget_name("voice");
    crate::step_list_view::nest(&row);
    if ui.working_on(voices::SNAP) {
        row.add_suffix(&ui.status_for(voices::SNAP));
        return row;
    }
    let Some((label, components)) = fix else {
        return row;
    };
    let allowed = if components.is_empty() {
        crate::ui::capabilities::can_switch_connections()
    } else {
        crate::ui::capabilities::can_install_providers()
    };
    if !allowed {
        return row;
    }
    let button = gtk::Button::builder()
        .label(&label)
        .valign(gtk::Align::Center)
        .build();
    crate::processing_ui::describe(button.upcast_ref(), &subtitle);
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(voices::SNAP, Action::Install(components.clone()));
            }
        }
    });
    row.add_suffix(&button);
    row
}

#[cfg(test)]
mod tests {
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
            let install =
                |c: &str| Some((voices::SNAP.to_owned(), Action::Install(vec![c.into()])));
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
}
