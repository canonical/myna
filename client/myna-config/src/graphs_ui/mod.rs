//! Shared controls for the setup editor, Add Setup menu, and Plugins page:
//! audio source, speech model, trigger, outputs, file chooser, dictation
//! switch, and the memory each speech model uses now.

use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use libadwaita::prelude::*;

use myna_graphs::graphs::Graph;

use crate::processing_ui::{ProcessingUi, name_button};
use myna_control::graphs_view;

mod chips;
mod models;
mod outputs;
mod sources;
mod start;

use chips::chip_content;
pub(crate) use chips::{change, menu_item_noted, name_menu, popover_list};
pub(crate) use models::model_chip_with;
#[cfg(test)]
pub(crate) use models::pick_model;
pub(crate) use outputs::sink_menu;
pub(crate) use sources::source_chip_with;
pub(crate) use start::trigger_chip_with;

/// The graph's own model snap, or else the one Myna is connected to, or the
/// only one served: with several and none chosen the daemon refuses to
/// guess, so the chip names none.
pub(crate) fn model_snap(ui: &ProcessingUi, graph: &Graph, models: &[String]) -> Option<String> {
    let switched = || {
        let hub = ui.model_hub()?;
        let choices = hub.choices();
        Some(choices.into_iter().find(|c| c.in_use)?.snap)
    };
    graph
        .model
        .provider
        .clone()
        .or_else(switched)
        .or_else(|| match models {
            [only] => Some(only.clone()),
            _ => None,
        })
}

pub(crate) fn model_name(snap: Option<&str>) -> String {
    match snap {
        Some(snap) => myna_control::model_family::model_family(snap).name,
        None => gettextrs::gettext("No speech model"),
    }
}

/// The button that picks the file this file setup transcribes.
pub(crate) fn choose_file_button(id: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&chip_content(
            &gettextrs::gettext("Choose File…"),
            Some("document-open-symbolic"),
        ))
        .css_classes(["chip", "choose"])
        .build();
    // TRANSLATORS: the Choose File button read aloud; {setup} is the setup's name.
    let frame = gettextrs::gettext("Choose File to transcribe with {setup}");
    name_button(&button, &frame.replace("{setup}", name));
    button.connect_clicked({
        let id = id.to_owned();
        move |button| crate::transcribe_ui::choose_for(button.upcast_ref(), Some(&id))
    });
    button
}

/// Each speech model in use and its memory now, in a line.
pub(crate) fn memory(models: &[String]) -> gtk::Label {
    let parts: Vec<String> = models
        .iter()
        .map(|snap| {
            let used = myna_control::usage::provider_memory(snap);
            let value = used.map_or_else(|| gettextrs::gettext("not running"), graphs_view::bytes);
            format!(
                "{} {value}",
                myna_control::model_family::model_family(snap).name
            )
        })
        .collect();
    let loaded = if parts.is_empty() {
        gettextrs::gettext("No speech model is connected.")
    } else {
        // TRANSLATORS: {models} lists each speech model and its memory.
        let frame = gettextrs::gettext("Loaded: {models}.");
        frame.replace("{models}", &parts.join(" · "))
    };
    let text = format!(
        "{loaded} {}",
        gettextrs::gettext(
            "A model loads once, however many setups use it, and lets go of its memory after five minutes unused."
        )
    );
    gtk::Label::builder()
        .name("speech-model-memory")
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["graph-footer"])
        .build()
}

pub(crate) fn dictation_switch(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    name: &str,
    on: bool,
) -> gtk::Switch {
    let switch = gtk::Switch::builder()
        .active(on)
        .valign(gtk::Align::Center)
        .build();
    // TRANSLATORS: the switch on a dictation setup's editor; {name} is the setup.
    let frame = gettextrs::gettext("Use {name}");
    switch.update_property(&[gtk::accessible::Property::Label(
        &frame.replace("{name}", name),
    )]);
    switch.connect_state_set({
        let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
        move |switch, state| {
            let Some(ui) = ui.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let mut processing = ui.processing();
            // Off hands dictation to another setup; the last one stays on.
            let changed = if state {
                processing.activate(Some(&id))
            } else {
                processing.deactivate(&id)
            };
            if changed {
                ui.write(&processing);
                return glib::Propagation::Proceed;
            }
            if !state {
                switch.set_active(true);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    switch
}

#[cfg(test)]
mod tests;
