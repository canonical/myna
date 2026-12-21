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
mod tests;
