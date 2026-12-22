//! Per-setup and shared speech-model selection.

use super::chips::{chip_content_with, name_menu};
use crate::processing_ui::{ProcessingUi, describe};
use gtk4 as gtk;
use libadwaita::prelude::*;
use myna_graphs::graphs::{Graph, Kind};
use std::rc::Rc;

/// The speech model: pick another installed one, or open its settings.
pub(crate) fn model_chip_with(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    name: &str,
    wrap: bool,
) -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    let button = gtk::MenuButton::builder()
        .child(&chip_content_with(name, None, wrap))
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "model"])
        .build();
    // Filled on every open: Model Settings' list moves while a switch or
    // an install runs, and the recommendation arrives late.
    let fill = {
        let (ui, id, own) = (
            Rc::downgrade(ui),
            graph.id.clone(),
            graph.model.provider.clone(),
        );
        move |popover: &gtk::Popover| {
            if let Some(ui) = ui.upgrade() {
                popover.set_child(Some(&model_list(&ui, &id, own.as_deref(), popover)));
            }
        }
    };
    fill(&popover);
    popover.connect_show(fill);
    // TRANSLATORS: the model chip read aloud; {model} is the speech model.
    let frame = gettextrs::gettext("{model}, speech model, choose another or open its settings");
    name_menu(&button, &frame.replace("{model}", name));
    button
}

/// The installed models as Model Settings lists them, each with its
/// recommendation; then Manage Speech Models and Model Settings. A setup
/// with no model of its own runs on Myna's, which the first row says by
/// name; picking another model names it on this setup alone, and the
/// shared model is changed from its own list.
pub(super) fn model_list(
    ui: &Rc<ProcessingUi>,
    id: &str,
    own: Option<&str>,
    popover: &gtk::Popover,
) -> gtk::Box {
    model_menu(ui, id, own, popover, false)
}

/// Let a radio's words break over lines, so large text narrows the menu
/// instead of running it past a narrow window.
/// A recommendation's pill: one line, whatever the text size.
pub(super) fn best_pill(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .halign(gtk::Align::Start)
        .margin_start(28)
        .css_classes(["recommended-pill"])
        .build()
}

/// Under a speech model that lacks the language dictated: why, in a line.
fn unsuitable_note(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .halign(gtk::Align::Start)
        .margin_start(28)
        .wrap(true)
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build()
}

pub(super) fn wrap_radio(radio: &gtk::CheckButton) {
    if let Some(label) = radio.last_child().and_downcast::<gtk::Label>() {
        label.set_wrap(true);
        label.set_xalign(0.0);
        label.set_max_width_chars(22);
    }
}

pub(super) fn model_menu(
    ui: &Rc<ProcessingUi>,
    id: &str,
    own: Option<&str>,
    popover: &gtk::Popover,
    shared: bool,
) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    list.set_margin_start(6);
    list.set_margin_end(6);
    let Some(hub) = ui.model_hub() else {
        return list;
    };
    let choices = hub.choices();
    // Captions show words as they are said: only a model that can stream.
    let captions = !shared
        && ui
            .processing()
            .graph(id)
            .is_some_and(|g| g.kind == Kind::Captions);
    let shared_streams = choices
        .iter()
        .find(|c| c.in_use)
        .is_none_or(|c| myna_control::setup_start::suits_captions(&c.snap));
    // Nothing is chosen, so the chip shows the one model the daemon serves,
    // or none among several: the menu checks the same.
    let fallback = (!shared && own.is_none() && !choices.iter().any(|c| c.in_use))
        .then(|| match ui.models.borrow().as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        })
        .flatten();
    // One switch at a time: the others wait until it is done. A runtime that
    // switches nothing shows the model in use and waits for nothing.
    let switching =
        choices.iter().any(|c| c.switching) || !crate::ui::capabilities::can_switch_connections();
    let context = ModelMenu {
        ui,
        id,
        own,
        popover,
        shared,
        captions,
        switching,
    };
    let group = menu_heading(
        context,
        &list,
        &choices,
        shared_streams,
        fallback.as_deref(),
    );
    menu_models(
        context,
        &list,
        choices,
        shared_streams,
        fallback.as_deref(),
        group,
    );
    menu_actions(context, &list, hub.hint());
    list
}

/// Picking `snap` on setup `id` names it on that setup alone; every other
/// setup keeps its model. Models are connected side by side, so one not
/// yet connected is connected beside the others.
pub(crate) fn pick_model(ui: &Rc<ProcessingUi>, id: &str, snap: &str, connected: bool) {
    let Some(hub) = ui.model_hub() else {
        return;
    };
    let mut processing = ui.processing();
    if let Some(graph) = processing.graph_mut(id) {
        if graph.model.provider.as_deref() != Some(snap) {
            graph.model.provider = Some(snap.to_owned());
            ui.write(&processing);
        }
    }
    if !connected {
        hub.connect(snap);
    }
}

/// Setup `id` stops naming a model and follows Myna's again.
pub(crate) fn use_shared_model(ui: &Rc<ProcessingUi>, id: &str) {
    let mut processing = ui.processing();
    if let Some(graph) = processing.graph_mut(id) {
        if graph.model.provider.take().is_some() {
            ui.write(&processing);
        }
    }
}

/// Make `snap` the model every setup naming none runs on.
pub(super) fn hub_switch(ui: &Rc<ProcessingUi>, snap: &str) {
    if let Some(hub) = ui.model_hub() {
        hub.switch_to(snap);
    }
}

#[derive(Clone, Copy)]
struct ModelMenu<'a> {
    ui: &'a Rc<ProcessingUi>,
    id: &'a str,
    own: Option<&'a str>,
    popover: &'a gtk::Popover,
    shared: bool,
    captions: bool,
    switching: bool,
}

fn menu_heading(
    context: ModelMenu<'_>,
    list: &gtk::Box,
    choices: &[crate::processing_ui::ModelChoice],
    shared_streams: bool,
    fallback: Option<&str>,
) -> Option<gtk::CheckButton> {
    let ModelMenu {
        ui,
        id,
        own,
        popover,
        shared,
        captions,
        switching,
    } = context;
    let mut group = None;
    if shared {
        let back = gtk::Button::builder()
            .label(gettextrs::gettext("Back"))
            .css_classes(["flat"])
            .halign(gtk::Align::Start)
            .build();
        back.connect_clicked({
            let (ui, id, own, popover) = (
                Rc::downgrade(ui),
                id.to_owned(),
                own.map(str::to_owned),
                popover.clone(),
            );
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    popover.set_child(Some(&model_menu(&ui, &id, own.as_deref(), &popover, false)));
                }
            }
        });
        list.append(&back);
        list.append(
            &gtk::Label::builder()
                .label(gettextrs::gettext(
                    "Used by every setup that does not choose its own model",
                ))
                .wrap(true)
                .max_width_chars(32)
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    } else {
        let shared_name = choices
            .iter()
            .find(|c| c.in_use)
            .map_or_else(|| gettextrs::gettext("No speech model"), |c| c.name.clone());
        // TRANSLATORS: A model menu row; {model} is the speech model that every setup without its own uses.
        let frame = gettextrs::gettext("Same as everyone ({model})");
        let radio = gtk::CheckButton::builder()
            .label(frame.replace("{model}", &shared_name))
            .active(own.is_none() && fallback.is_none())
            .sensitive(!switching)
            .hexpand(true)
            .build();
        wrap_radio(&radio);
        radio.connect_toggled({
            let (ui, id, popover) = (Rc::downgrade(ui), id.to_owned(), popover.clone());
            move |radio| {
                let Some(ui) = ui.upgrade().filter(|_| radio.is_active()) else {
                    return;
                };
                popover.popdown();
                use_shared_model(&ui, &id);
            }
        });
        group = Some(radio.clone());
        let line = gtk::Box::new(gtk::Orientation::Vertical, 2);
        line.set_visible(!captions || shared_streams);
        line.append(&radio);
        // The model it names is not listed again below, so its pill is here.
        if let Some(best) = choices
            .iter()
            .find(|c| c.in_use)
            .and_then(|c| c.best.as_ref())
        {
            line.append(&best_pill(best));
            describe(radio.upcast_ref(), best);
        }
        let spoken = ui.dictated().language;
        if let Some(note) = choices
            .iter()
            .find(|c| c.in_use)
            .and_then(|c| myna_control::model_family::cannot_run_on(&c.snap, &spoken))
        {
            line.append(&unsuitable_note(&note));
            describe(radio.upcast_ref(), &note);
        }
        list.append(&line);
    }
    group
}

fn menu_models(
    context: ModelMenu<'_>,
    list: &gtk::Box,
    choices: Vec<crate::processing_ui::ModelChoice>,
    shared_streams: bool,
    fallback: Option<&str>,
    mut group: Option<gtk::CheckButton>,
) {
    let ModelMenu {
        ui,
        id,
        own,
        popover,
        shared,
        captions,
        switching,
    } = context;
    let spoken = ui.dictated().language;
    let following = !shared && own.is_none() && (!captions || shared_streams);
    for choice in choices {
        // Following the shared model, its own row would be the same choice
        // twice; pinning it is offered once the setup names a model.
        if following && choice.in_use {
            continue;
        }
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        cell.append(&line);
        // Captions show words as they are said: a model that writes only
        // after a pause is listed, with why it cannot be chosen.
        let batch = captions && !myna_control::setup_start::suits_captions(&choice.snap);
        let picked = if shared {
            choice.in_use
        } else {
            own == Some(choice.snap.as_str()) || fallback == Some(choice.snap.as_str())
        };
        let radio = gtk::CheckButton::builder()
            .label(&choice.name)
            .active(picked)
            .hexpand(true)
            .sensitive(choice.installing.is_none() && !switching && !batch)
            .build();
        wrap_radio(&radio);
        radio.set_group(group.as_ref());
        group.get_or_insert_with(|| radio.clone());
        line.append(&radio);
        let state = match (&choice.installing, choice.switching) {
            (Some(installing), _) => Some(installing.clone()),
            (None, true) => Some(gettextrs::gettext("Changing model…")),
            // TRANSLATORS: Under a speech model a captions setup cannot use: it writes only once the speaker pauses.
            (None, false) if batch => Some(gettextrs::gettext("Writes only after a pause")),
            (None, false) => myna_control::model_family::cannot_run_on(&choice.snap, &spoken),
        };
        if let Some(state) = &state {
            line.append(
                &gtk::Label::builder()
                    .label(state)
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
            describe(radio.upcast_ref(), state);
        }
        if choice.switching {
            let cancel = gtk::Button::builder()
                .label(gettextrs::gettext("Cancel"))
                .css_classes(["flat"])
                .valign(gtk::Align::Center)
                .build();
            cancel.connect_clicked({
                let ui = Rc::downgrade(ui);
                move |_| {
                    if let Some(hub) = ui.upgrade().and_then(|ui| ui.model_hub()) {
                        hub.cancel_switch();
                    }
                }
            });
            cell.append(&cancel);
        }
        if let Some(best) = &choice.best {
            cell.append(&best_pill(best));
            describe(radio.upcast_ref(), best);
        }
        radio.connect_toggled({
            let (ui, id, snap, connected, popover) = (
                Rc::downgrade(ui),
                id.to_owned(),
                choice.snap.clone(),
                choice.connected,
                popover.clone(),
            );
            move |radio| {
                let Some(ui) = ui.upgrade().filter(|_| radio.is_active()) else {
                    return;
                };
                popover.popdown();
                if shared {
                    hub_switch(&ui, &snap);
                } else {
                    pick_model(&ui, &id, &snap, connected);
                }
            }
        });
        list.append(&cell);
    }
}

fn menu_actions(context: ModelMenu<'_>, list: &gtk::Box, hint: Option<String>) {
    let ModelMenu {
        ui,
        id,
        own,
        popover,
        shared,
        ..
    } = context;
    list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let manage = gtk::Button::builder()
        .label(gettextrs::gettext("Manage Speech Models"))
        .css_classes(["flat"])
        .build();
    crate::kind_tabs::wrap_label(&manage);
    manage.connect_clicked({
        let (ui, popover) = (Rc::downgrade(ui), popover.clone());
        move |_| {
            popover.popdown();
            if let Some(ui) = ui.upgrade() {
                crate::plugins_ui::open(&ui, Some(myna_control::plugins::SPEECH_MODELS));
            }
        }
    });
    list.append(&manage);
    if !shared && crate::ui::capabilities::can_switch_connections() {
        let change = gtk::Button::builder()
            .label(gettextrs::gettext("Change the Shared Model"))
            .css_classes(["flat"])
            .build();
        crate::kind_tabs::wrap_label(&change);
        change.connect_clicked({
            let (ui, id, own, popover) = (
                Rc::downgrade(ui),
                id.to_owned(),
                own.map(str::to_owned),
                popover.clone(),
            );
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    popover.set_child(Some(&model_menu(&ui, &id, own.as_deref(), &popover, true)));
                }
            }
        });
        list.append(&change);
    }
    if let Some(hint) = hint {
        describe(manage.upcast_ref(), &hint);
        list.append(
            &gtk::Label::builder()
                .label(hint)
                .wrap(true)
                .max_width_chars(32)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }
    let settings = gtk::Button::builder()
        .label(gettextrs::gettext("Model Settings"))
        .css_classes(["flat"])
        .build();
    crate::kind_tabs::wrap_label(&settings);
    settings.connect_clicked({
        let (ui, id, own, popover) = (
            Rc::downgrade(ui),
            id.to_owned(),
            own.map(str::to_owned),
            popover.clone(),
        );
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.open_model(&id, own.as_deref(), popover.upcast_ref());
            }
            popover.popdown();
        }
    });
    list.append(&settings);
}
