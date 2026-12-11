//! The Voice row of a setup that reads aloud: Automatic, or one of the
//! installed voices (the daemon's `Voices`).

use std::rc::Rc;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use myna_core::graphs::{Graph, Sink};
use myna_core::voice_wire::Voice;

use crate::graphs_ui;
use crate::processing_ui::ProcessingUi;

/// What the property holds, or nothing when it is absent or unreadable.
pub(crate) fn parse(json: Option<&str>) -> Vec<Voice> {
    json.and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

/// The language `graph` reads aloud in, when the setup itself says: what it
/// translates to for that output, else the one it assumes.
fn language(graph: &Graph) -> Option<String> {
    let speak = graph.outputs.iter().find(|o| o.sink == Sink::Speak)?;
    let to = speak
        .steps
        .iter()
        .chain(&graph.steps)
        .filter(|step| step.on)
        .find_map(|step| step.params.get("to"));
    let tag = to.cloned().unwrap_or_else(|| graph.language.clone());
    let bare = tag.split(['-', '_']).next().unwrap_or_default();
    (!bare.is_empty()).then(|| bare.to_owned())
}

/// The choices as (voice id, words), Automatic first, and which is chosen.
/// A voice that is not installed, or reads another language, shows as
/// Automatic, which is what happens to it.
pub(crate) fn choices(graph: &Graph, voices: &[Voice]) -> (Vec<(Option<String>, String)>, usize) {
    let language = language(graph);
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

/// The row for `graph`; none when it reads nothing aloud.
pub(crate) fn row(ui: &Rc<ProcessingUi>, graph: &Graph) -> Option<adw::PreferencesRow> {
    graph.outputs.iter().find(|o| o.sink == Sink::Speak)?;
    let (choices, selected) = choices(graph, &ui.voices.borrow());
    let title = gettextrs::gettext("Voice");
    if choices.len() == 1 {
        let row = adw::ActionRow::builder()
            .title(&title)
            .subtitle(gettextrs::gettext(
                "No voice for this language is installed",
            ))
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        row.set_widget_name("voice");
        return Some(row.upcast());
    }
    let labels: Vec<&str> = choices.iter().map(|(_, words)| words.as_str()).collect();
    let combo = adw::ComboRow::builder()
        .title(&title)
        .model(&gtk::StringList::new(&labels))
        .selected(u32::try_from(selected).unwrap_or(0))
        .use_markup(false)
        .build();
    combo.set_widget_name("voice");
    let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
    let ids: Vec<Option<String>> = choices.into_iter().map(|(id, _)| id).collect();
    combo.connect_selected_notify(move |combo| {
        let chosen = ids.get(combo.selected() as usize).cloned().flatten();
        if let Some(ui) = ui.upgrade() {
            graphs_ui::change(&ui, &id, |g| g.voice = chosen);
        }
    });
    Some(combo.upcast())
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::graphs::presets;

    fn voices() -> Vec<Voice> {
        parse(Some(
            r#"[{"id":"es_ES-davefx-medium","language":"es-ES","name":"Davefx"},
                {"id":"en_US-norman-medium","language":"en-US","name":"Norman"}]"#,
        ))
    }

    fn interpreter() -> Graph {
        presets().remove(3)
    }

    #[test]
    fn only_voices_of_the_translation_are_offered() {
        let (offered, selected) = choices(&interpreter(), &voices());
        let words: Vec<_> = offered.iter().map(|(_, w)| w.as_str()).collect();
        assert_eq!(words, ["Automatic", "Davefx (es-ES)"]);
        assert_eq!(selected, 0);
    }

    #[test]
    fn the_stored_voice_is_selected_and_one_that_cannot_read_is_not() {
        let mut graph = interpreter();
        graph.voice = Some("es_ES-davefx-medium".into());
        assert_eq!(choices(&graph, &voices()).1, 1);
        graph.voice = Some("en_US-norman-medium".into());
        assert_eq!(choices(&graph, &voices()).1, 0);
        graph.outputs[1].steps.clear();
        let (offered, selected) = choices(&graph, &voices());
        assert_eq!(offered.len(), 3, "no language known: all of them");
        assert_eq!(offered[selected].0.as_deref(), Some("en_US-norman-medium"));
    }

    #[test]
    fn an_unreadable_property_offers_nothing() {
        assert!(parse(Some("[")).is_empty());
        assert!(parse(None).is_empty());
    }
}
