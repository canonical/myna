//! Setup cards and their step chips.

use super::chips::{arrow, chip, chip_content, menu_item, name_menu, popover_list};
use super::models::model_chip;
use super::outputs::{add_output_chip, output_chip, text_file_chip};
use super::sources::source_chip;
use super::start::trigger_chip;
use super::{CGROUPS, model_name, model_snap};
use crate::processing_ui::{ProcessingUi, describe, name_button};
use crate::ui::ChipFlow;
use crate::{graphs_view, step_view};
use gtk4 as gtk;
use gtk4::glib;
use libadwaita::prelude::*;
use myna_graphs::graphs::{Graph, Kind, Sink};
use std::path::Path;
use std::rc::Rc;

/// One graph: icon, name, status and switch over its chips.
pub(super) fn card(ui: &Rc<ProcessingUi>, graph: &Graph, models: &[String], on: bool) -> gtk::Box {
    let world = ui.world();
    let lines = step_view::lines(graph, &ui.dictated(), &world);
    let steps = crate::processing_ui::summary(graph, &lines, &world, &ui.dictated());
    let snap = model_snap(ui, graph, models);
    let model = model_name(snap.as_deref());
    let name = graphs_view::name(graph);

    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .accessible_role(gtk::AccessibleRole::Group)
        .css_classes(["card", "graph-card"])
        .build();
    card.update_property(&[gtk::accessible::Property::Label(&name)]);
    describe(
        card.upcast_ref(),
        &graphs_view::path(graph, &model, &steps, on),
    );

    card.append(&card_head(ui, graph, &name, on));
    card.append(&card_flow(
        ui,
        graph,
        models,
        snap.as_deref(),
        &model,
        &card,
    ));
    if graph.kind == Kind::File {
        let drop = gtk::Label::builder()
            .label(gettextrs::gettext("Drop audio or video here"))
            .wrap(true)
            .css_classes(["graph-drop"])
            .build();
        card.append(&drop);
    }
    if let Some(note) = graphs_view::note(graph) {
        card.append(
            &gtk::Label::builder()
                .label(note)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "graph-note"])
                .build(),
        );
    }
    card
}

fn card_head(ui: &Rc<ProcessingUi>, graph: &Graph, name: &str, on: bool) -> gtk::Box {
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let icon = gtk::Image::builder()
        .icon_name(kind_icon(graph.kind))
        .pixel_size(24)
        .valign(gtk::Align::Start)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    head.append(&icon);
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
    titles.set_hexpand(true);
    let title = gtk::Label::builder()
        .label(name)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["heading"])
        .build();
    let status = gtk::Label::builder()
        .label(match graphs_view::own_keys(graph) {
            Some(keys) => {
                graphs_view::status_with_keys(graph, &crate::shortcut_ui::key_label(keys))
            }
            None if graph.kind == Kind::Captions => ui.captions_status(graph),
            None => graphs_view::status(graph, on),
        })
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();
    status.set_visible(!status.label().is_empty());
    let named = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    named.append(&title);
    let large = gtk::Settings::default().is_some_and(|s| graphs_view::large_text(s.gtk_xft_dpi()));
    let mut pills = Vec::new();
    if let Some(caveat) = graphs_view::caveat(graph) {
        pills.push(crate::processing_ui::caveat_pill(&caveat));
    }
    // Beside the name at normal size; under it when large text would
    // squeeze the name.
    for pill in &pills {
        if !large {
            named.append(pill);
        }
    }
    titles.append(&named);
    titles.append(&status);
    if large {
        for pill in &pills {
            pill.set_halign(gtk::Align::Start);
            titles.append(pill);
        }
    }
    head.append(&titles);
    let delete = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    // TRANSLATORS: {setup} is a setup's name, such as "Clean and tidy".
    let frame = gettextrs::gettext("Delete {setup}");
    let named = frame.replace("{setup}", name);
    name_button(&delete, &named);
    delete.set_tooltip_text(Some(&named));
    delete.connect_clicked({
        let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.delete(&id);
            }
        }
    });
    head.append(&delete);
    // A setup with keys of its own has nothing to switch.
    if graph.kind == Kind::Dictation && graphs_view::own_keys(graph).is_none() {
        head.append(&dictation_switch(ui, graph, name, on));
    }
    if graph.kind == Kind::Captions {
        head.append(&crate::captions_live::switch(ui, graph, name));
    }
    head
}

fn card_flow(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    models: &[String],
    snap: Option<&str>,
    model: &str,
    card: &gtk::Box,
) -> ChipFlow {
    let world = ui.world();
    let name = graphs_view::name(graph);
    let flow = ChipFlow::default();
    if graph.kind == Kind::File {
        flow.append(&choose_file_button(&graph.id, &name));
        crate::transcribe_ui::accept_drops(card, {
            let id = graph.id.clone();
            move |files| crate::transcribe_ui::open_for(&files, Some(&id))
        });
    } else {
        // Captions run while on: a chip saying so only takes room.
        if graph.kind == Kind::Dictation {
            flow.append(&trigger_chip(ui, graph));
            flow.append(&arrow());
        }
        flow.append(&source_chip(ui, graph));
    }
    flow.append(&arrow());
    flow.append(&model_chip(ui, graph, models, snap, model));
    flow.append(&arrow());
    // One chip for every step, so a long setup still fits a line; it
    // opens the editor, which orders, adds and removes them.
    let labels: Vec<String> = graph
        .steps
        .iter()
        .filter(|s| s.on)
        .map(|step| match step.params.get("to") {
            Some(to) => format!(
                "{} · {}",
                world.label(&step.task),
                step_view::tongue_name(to)
            ),
            None => world.label(&step.task),
        })
        .collect();
    let steps_chip: gtk::Widget = if let Some(label) = graphs_view::steps_chip(&labels) {
        // TRANSLATORS: the steps chip read aloud; {steps} lists them in order.
        let frame = gettextrs::gettext("Steps: {steps}, choose what to do");
        let category = graph
            .steps
            .iter()
            .find_map(|step| crate::plugins::category_of_task(&step.task));
        steps_menu(
            ui,
            &label,
            &frame.replace("{steps}", &labels.join(", ")),
            &graph.id,
            category,
        )
    } else {
        let add = chip(
            &gettextrs::gettext("Add a step"),
            Some("list-add-symbolic"),
            "add",
        );
        // TRANSLATORS: the add-step chip read aloud; {setup} is the setup's name.
        let frame = gettextrs::gettext("Add a step to {setup}");
        name_button(&add, &frame.replace("{setup}", &name));
        add.connect_clicked({
            let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    crate::graph_editor_ui::open_adding(&ui, &id);
                }
            }
        });
        add.upcast()
    };
    flow.append(&steps_chip);
    flow.append(&arrow());
    for (index, output) in graph.outputs.iter().enumerate() {
        if graphs_view::shows_output(graph, &output.sink) {
            flow.append(&output_chip(ui, graph, index, &output.sink));
        }
    }
    if graphs_view::saves_text_file(graph) {
        flow.append(&text_file_chip());
    }
    if graphs_view::can_add_output(graph) {
        flow.append(&add_output_chip(ui, graph));
    }
    flow
}

/// The steps chip: its menu edits the steps or manages the plugins that
/// give them, opening the page at the first step's category.
pub(super) fn steps_menu(
    ui: &Rc<ProcessingUi>,
    label: &str,
    named: &str,
    id: &str,
    category: Option<&str>,
) -> gtk::Widget {
    let popover = gtk::Popover::new();
    let list = popover_list();
    let edit = menu_item(
        &gettextrs::gettext("Edit Steps"),
        "view-list-symbolic",
        false,
    );
    edit.connect_clicked({
        let (ui, id, popover) = (Rc::downgrade(ui), id.to_owned(), popover.clone());
        move |_| {
            popover.popdown();
            if let Some(ui) = ui.upgrade() {
                crate::graph_editor_ui::open(&ui, &id);
            }
        }
    });
    list.append(&edit);
    let manage = menu_item(
        &gettextrs::gettext("Manage Plugins"),
        "view-grid-symbolic",
        false,
    );
    manage.connect_clicked({
        let (ui, category, popover) = (
            Rc::downgrade(ui),
            category.map(str::to_owned),
            popover.clone(),
        );
        move |_| {
            popover.popdown();
            if let Some(ui) = ui.upgrade() {
                crate::plugins_ui::open(&ui, category.as_deref());
            }
        }
    });
    list.append(&manage);
    popover.set_child(Some(&list));
    let button = gtk::MenuButton::builder()
        .child(&chip_content(label, Some("view-list-symbolic")))
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "step"])
        .build();
    name_menu(&button, named);
    button.upcast()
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
            let used = graphs_view::memory_in_use(Path::new(CGROUPS), snap);
            let value = used.map_or_else(|| gettextrs::gettext("not running"), graphs_view::bytes);
            format!("{} {value}", crate::model_family::model_family(snap).name)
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

pub(super) fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Dictation => "audio-input-microphone-symbolic",
        Kind::Captions => "media-view-subtitles-symbolic",
        Kind::File => "text-x-generic-symbolic",
    }
}

pub(super) fn sink_icon(sink: &Sink) -> &'static str {
    match sink {
        Sink::Type => "input-keyboard-symbolic",
        Sink::Captions => "media-view-subtitles-symbolic",
        Sink::Clipboard => "edit-copy-symbolic",
        Sink::File { .. } => "document-save-symbolic",
        Sink::Speak => "audio-volume-high-symbolic",
    }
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
    // TRANSLATORS: the switch on a graph's card; {name} is the graph.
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
