//! The Advanced page: a card per graph, its parts as one wrapping flow of
//! chips (source, speech model, steps, outputs) in reading order, so it
//! reads by keyboard and screen reader as it reads by eye. Steps and
//! outputs open the graph's editor; the model chip picks a model or opens
//! Model Settings, since a model's settings are its snap's. Below, the
//! memory each speech model uses now.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::graphs::{self, Graph, Kind, Output, Sink, Source, Trigger};

use crate::graphs_view;
use crate::processing_ui::{describe, name_button, ProcessingUi};
use crate::step_view;
use crate::ui::ChipFlow;

/// An open Advanced page and the groups a refresh refills.
pub struct Advanced {
    kind: Kind,
    page: adw::NavigationPage,
    content: gtk::Box,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

impl Advanced {
    #[cfg(test)]
    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }
}

const CGROUPS: &str = "/sys/fs/cgroup/system.slice";

/// Push the Advanced page of `kind`'s setups: dictation's holds the
/// plugins and memory too.
pub fn open(ui: &Rc<ProcessingUi>, kind: Kind) {
    // Wider than a PreferencesPage's 600 px clamp, so a graph's chips fit
    // on one line in a default-sized window.
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(12)
        .margin_end(12)
        .build();
    let clamp = adw::Clamp::builder()
        .maximum_size(1100)
        .tightening_threshold(1100)
        .child(&content)
        .build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build();
    let page = crate::processing_ui::subpage(&title(kind), &scrolled);
    page.connect_hidden({
        let ui = Rc::downgrade(ui);
        move |page| {
            let Some(ui) = ui.upgrade() else { return };
            if ui.pushed(page) {
                return;
            }
            ui.advanced.borrow_mut().retain(|a| &a.page != page);
        }
    });
    // One page per kind: opening it again shows the one that is open.
    ui.advanced.borrow_mut().retain(|a| a.kind != kind);
    ui.advanced.borrow_mut().push(Advanced {
        kind,
        page: page.clone(),
        content,
        groups: RefCell::default(),
    });
    ui.nav().push(&page);
    refresh(ui);
    // Into the page, not left on its scroll pane: the next Tab would go
    // back up to the window's tabs.
    let first = ui
        .advanced
        .borrow()
        .iter()
        .find(|a| a.kind == kind)
        .and_then(|a| a.groups.borrow().first().cloned());
    if let Some(group) = first {
        group.child_focus(gtk::DirectionType::TabForward);
    }
}

/// Whether `graph` is listed on `kind`'s page: its kind's, and one that
/// cannot run yet is kept in the store and left off the page.
fn shown_on(graph: &Graph, kind: Kind) -> bool {
    graph.kind == kind && !graphs_view::cannot_run_yet(graph)
}

/// The title of `kind`'s page.
fn title(kind: Kind) -> String {
    match kind {
        Kind::Dictation => gettextrs::gettext("Advanced"),
        Kind::Captions => gettextrs::gettext("Caption Setups"),
        Kind::File => gettextrs::gettext("Transcribe Setups"),
    }
}

/// Show the graphs as stored, on each page that is open.
pub fn refresh(ui: &Rc<ProcessingUi>) {
    for advanced in ui.advanced.borrow().iter() {
        refresh_page(ui, advanced);
    }
}

fn refresh_page(ui: &Rc<ProcessingUi>, advanced: &Advanced) {
    let kind = advanced.kind;
    for group in advanced.groups.borrow_mut().drain(..) {
        advanced.content.remove(&group);
    }
    let processing = ui.processing();
    let active = processing.active().map(|g| g.id.clone());
    let models = ui.models.borrow().clone();

    let graphs = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Your Setups"))
        .build();
    if kind == Kind::Dictation {
        graphs.set_description(Some(&graphs_view::dictation_list_note()));
    }
    let add = crate::add_setup_ui::button(ui, kind);
    graphs.set_header_suffix(Some(&add));
    let cards = gtk::Box::new(gtk::Orientation::Vertical, 18);
    for graph in processing.graphs.iter().filter(|g| shown_on(g, kind)) {
        let on = active.as_deref() == Some(graph.id.as_str());
        cards.append(&card(ui, graph, &models, on));
    }
    graphs.add(&cards);
    advanced.content.append(&graphs);

    let mut snaps = models.clone();
    for graph in processing.graphs.iter().filter(|g| g.kind == kind) {
        if let Some(snap) = &graph.model.snap {
            if !snaps.contains(snap) {
                snaps.push(snap.clone());
            }
        }
    }
    if kind != Kind::Dictation {
        *advanced.groups.borrow_mut() = vec![graphs];
        return;
    }
    let addons = adw::PreferencesGroup::new();
    addons.add(&crate::plugins_ui::entry_row(ui, None));
    advanced.content.append(&addons);
    let footer = adw::PreferencesGroup::new();
    footer.add(&memory(&snaps));
    advanced.content.append(&footer);
    *advanced.groups.borrow_mut() = vec![graphs, addons, footer];
}

/// The graph's own model snap, or else the one Myna is connected to.
pub(crate) fn model_snap(ui: &ProcessingUi, graph: &Graph, models: &[String]) -> Option<String> {
    let switched = || {
        let hub = ui.model_hub()?;
        let choices = hub.choices();
        Some(choices.into_iter().find(|c| c.in_use)?.snap)
    };
    graph
        .model
        .snap
        .clone()
        .or_else(switched)
        .or_else(|| models.first().cloned())
}

pub(crate) fn model_name(snap: Option<&str>) -> String {
    match snap {
        Some(snap) => crate::model_family::model_family(snap).name,
        None => gettextrs::gettext("No speech model"),
    }
}

/// One graph: icon, name, status and switch over its chips.
fn card(ui: &Rc<ProcessingUi>, graph: &Graph, models: &[String], on: bool) -> gtk::Box {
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
        .label(&name)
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
    let named = frame.replace("{setup}", &name);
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
    // A setup with keys of its own runs on them: nothing to switch.
    if graph.kind == Kind::Dictation && graphs_view::own_keys(graph).is_none() {
        let switch = gtk::Switch::builder()
            .active(on)
            .valign(gtk::Align::Center)
            .build();
        // TRANSLATORS: the switch on a graph's card; {name} is the graph.
        let frame = gettextrs::gettext("Use {name}");
        switch.update_property(&[gtk::accessible::Property::Label(
            &frame.replace("{name}", &name),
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
        head.append(&switch);
    }
    if graph.kind == Kind::Captions {
        head.append(&crate::captions_live::switch(ui, graph, &name));
    }
    card.append(&head);

    let flow = ChipFlow::default();
    if graph.kind == Kind::File {
        flow.append(&choose_file_button(&graph.id, &name));
        crate::transcribe_ui::accept_drops(&card, {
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
    flow.append(&model_chip(ui, graph, models, snap.as_deref(), &model));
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
    let steps_chip: gtk::Widget = match graphs_view::steps_chip(&labels) {
        Some(label) => {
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
        }
        None => {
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
        }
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
    card.append(&flow);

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

/// A decorative arrow between chips, hidden from assistive technology.
fn arrow() -> gtk::Label {
    let arrow = gtk::Label::builder()
        .label("→")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .css_classes(["graph-arrow"])
        .build();
    arrow.set_direction(gtk::TextDirection::Ltr);
    arrow
}

pub(crate) fn chip_content(label: &str, icon: Option<&str>) -> gtk::Box {
    chip_content_with(label, icon, true)
}

/// A chip's content; `wrap` lets its words break over lines, as on a
/// card, where the chips share a line. In a row the label keeps its
/// whole width instead and the row's own title gives way.
pub(crate) fn chip_content_with(label: &str, icon: Option<&str>, wrap: bool) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if let Some(icon) = icon {
        let image = gtk::Image::from_icon_name(icon);
        image.set_accessible_role(gtk::AccessibleRole::Presentation);
        content.append(&image);
    }
    content.append(
        &gtk::Label::builder()
            .label(label)
            .wrap(wrap)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .build(),
    );
    content
}

fn chip(label: &str, icon: Option<&str>, class: &str) -> gtk::Button {
    gtk::Button::builder()
        .child(&chip_content(label, icon))
        .css_classes(["chip", class])
        .build()
}

/// The steps chip: its menu edits the steps or manages the plugins that
/// give them, opening the page at the first step's category.
fn steps_menu(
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

pub(crate) fn name_menu(button: &gtk::MenuButton, name: &str) {
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    if let Some(inner) = button.first_child() {
        inner.update_property(&[gtk::accessible::Property::Label(name)]);
    }
}

/// Change graph `id` as `change` does and store it, if it is still there.
pub(crate) fn change(ui: &ProcessingUi, id: &str, change: impl FnOnce(&mut Graph)) {
    let mut processing = ui.processing();
    if let Some(graph) = processing.graph_mut(id) {
        change(graph);
        ui.write(&processing);
    }
}

pub(crate) fn popover_list() -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    list.set_margin_start(6);
    list.set_margin_end(6);
    list
}

/// A flat menu item in a chip's popover, ticked when it is the current one.
pub(crate) fn menu_item(label: &str, icon: &str, current: bool) -> gtk::Button {
    menu_item_noted(label, None, icon, current)
}

/// A menu item with a dimmed line under its label, read with it.
pub(crate) fn menu_item_noted(
    label: &str,
    note: Option<&str>,
    icon: &str,
    current: bool,
) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let image = gtk::Image::from_icon_name(icon);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    content.append(&image);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_hexpand(true);
    // A note keeps a width in characters, which large text turns into more
    // than a narrow window has.
    let large = gtk::Settings::default().is_some_and(|s| graphs_view::large_text(s.gtk_xft_dpi()));
    let note_width = if large { 12 } else { 30 };
    text.append(
        &gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(note_width)
            .build(),
    );
    if let Some(note) = note {
        text.append(
            &gtk::Label::builder()
                .label(note)
                .xalign(0.0)
                .wrap(true)
                .max_width_chars(note_width)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }
    content.append(&text);
    let tick = gtk::Image::from_icon_name("object-select-symbolic");
    tick.set_accessible_role(gtk::AccessibleRole::Presentation);
    tick.set_opacity(if current { 1.0 } else { 0.0 });
    content.append(&tick);
    let button = gtk::Button::builder()
        .child(&content)
        .css_classes(["flat"])
        .build();
    let said = note.map_or_else(|| label.to_owned(), |note| format!("{label}, {note}"));
    let named = if current {
        // TRANSLATORS: a menu item read aloud when it is the one in use.
        gettextrs::gettext("{item}, in use").replace("{item}", &said)
    } else {
        said
    };
    name_button(&button, &named);
    button
}

/// Text in a popover: dimmed, wrapping.
pub(crate) fn popover_note(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(34)
        .css_classes(["dim-label", "caption"])
        .build()
}

/// The button that picks the file this file setup transcribes.
fn choose_file_button(id: &str, name: &str) -> gtk::Button {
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

fn trigger_icon(trigger: Option<&Trigger>) -> &'static str {
    match trigger {
        Some(Trigger::Shortcut { .. }) => "input-keyboard-symbolic",
        _ => "media-playback-start-symbolic",
    }
}

/// A trigger as the chip says it: a recorded shortcut by its keys.
fn trigger_label(trigger: Option<&Trigger>) -> String {
    match trigger {
        Some(Trigger::Shortcut { keys: Some(keys) }) => crate::shortcut_ui::key_label(keys),
        other => other.map(graphs_view::trigger).unwrap_or_default(),
    }
}

/// What starts a dictation setup: the dictation shortcut, or one recorded
/// for it alone.
fn trigger_chip(ui: &Rc<ProcessingUi>, graph: &Graph) -> gtk::Widget {
    let current = graphs_view::trigger_of(graph);
    let label = trigger_label(current.as_ref());
    // TRANSLATORS: the trigger chip read aloud; {trigger} is what starts the setup.
    let frame = gettextrs::gettext("{trigger}, trigger, choose another");
    let popover = gtk::Popover::new();
    let list = popover_list();
    let own = menu_item(
        &gettextrs::gettext("Dictation Shortcut"),
        "input-keyboard-symbolic",
        matches!(current, Some(Trigger::Shortcut { keys: None })),
    );
    own.connect_clicked({
        let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
        move |_| {
            popover.popdown();
            if let Some(ui) = ui.upgrade() {
                change(&ui, &id, |graph| graph.trigger = None);
            }
        }
    });
    list.append(&own);
    let recorded = match &current {
        Some(Trigger::Shortcut { keys: Some(keys) }) => Some(keys.clone()),
        _ => None,
    };
    let record = menu_item(
        &recorded.as_deref().map_or_else(
            || gettextrs::gettext("Record Shortcut…"),
            crate::shortcut_ui::key_label,
        ),
        "media-record-symbolic",
        recorded.is_some(),
    );
    record.connect_clicked({
        let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
        move |button| {
            popover.popdown();
            record_shortcut(&ui, &id, button.upcast_ref());
        }
    });
    list.append(&record);
    list.append(&popover_note(&gettextrs::gettext(
        "Pressing a recorded shortcut starts a dictation with this setup, whichever one the dictation shortcut runs.",
    )));
    popover.set_child(Some(&list));
    let button = gtk::MenuButton::builder()
        .child(&chip_content(&label, Some(trigger_icon(current.as_ref()))))
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "trigger"])
        .build();
    name_menu(&button, &frame.replace("{trigger}", &label));
    button.upcast()
}

/// Ask for the keys that start graph `id`: a chord with Ctrl, Alt or Super,
/// or a function or media key, as the dictation shortcut takes. Escape or
/// closing keeps what there was.
fn record_shortcut(ui: &std::rc::Weak<ProcessingUi>, id: &str, over: &gtk::Widget) {
    let dialog = adw::AlertDialog::new(
        Some(&gettextrs::gettext("Record Shortcut")),
        Some(&gettextrs::gettext(
            "Press the keys to use, or Escape to cancel.",
        )),
    );
    dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let (ui, id, dialog) = (ui.clone(), id.to_owned(), dialog.downgrade());
        move |_, key, _, state| {
            let Some(dialog) = dialog.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match crate::shortcut_ui::capture_key(key, state) {
                crate::shortcut_ui::Capture::Cancel => {
                    dialog.close();
                }
                crate::shortcut_ui::Capture::Ignore => return glib::Propagation::Stop,
                crate::shortcut_ui::Capture::Take(keys) => {
                    dialog.close();
                    if let Some(ui) = ui.upgrade() {
                        claim_keys(&ui, &id, keys);
                    }
                }
            }
            glib::Propagation::Stop
        }
    });
    dialog.add_controller(keys);
    // A dialog with a button of its own has the focus that key events need;
    // a bare one took no key on libadwaita 1.5.
    let window = ui.upgrade().and_then(|ui| ui.root());
    match window.as_ref() {
        Some(window) => dialog.present(Some(window)),
        None => dialog.present(Some(over)),
    }
}

/// Give graph `id` the recorded `keys`, unless Myna or the desktop holds
/// them: another of Myna's shortcuts refuses, a reserved desktop key
/// refuses, and one the desktop gives up is replaced once the user agrees.
fn claim_keys(ui: &Rc<ProcessingUi>, id: &str, keys: String) {
    let desktop = crate::platform::Platform::current().activation();
    let Ok(chord) = myna_platform::activation::Accelerator::parse(&keys) else {
        return;
    };
    let label = crate::shortcut_ui::key_label(&keys);
    let dictation = desktop.as_ref().and_then(|d| d.binding().ok().flatten());
    let toast = |text: String| ui.toast(adw::Toast::new(&text));
    match crate::setup_keys::taken(&ui.processing(), dictation.as_ref(), id, &chord) {
        Some(crate::setup_keys::Taken::Dictation) => {
            return toast(
                gettextrs::gettext("{keys} is the dictation shortcut. Press a different shortcut.")
                    .replace("{keys}", &label),
            );
        }
        Some(crate::setup_keys::Taken::Setup(name)) => {
            return toast(
                gettextrs::gettext("{keys} already starts “{setup}”. Press a different shortcut.")
                    .replace("{keys}", &label)
                    .replace("{setup}", &name),
            );
        }
        None => {}
    }
    let conflict = desktop
        .as_ref()
        .and_then(|d| d.conflicts(&chord).ok())
        .and_then(|found| found.into_iter().next());
    let Some(conflict) = conflict else {
        return store_keys(ui, id, keys);
    };
    if conflict.reserved {
        return toast(
            gettextrs::gettext("{keys} is reserved for “{action}”. Press a different shortcut.")
                .replace("{keys}", &label)
                .replace("{action}", &conflict.action),
        );
    }
    let body = gettextrs::gettext(
        "{keys} is already used for “{action}”. Replacing it removes it from there.",
    )
    .replace("{keys}", &label)
    .replace("{action}", &conflict.action);
    let alert = adw::AlertDialog::new(Some(&gettextrs::gettext("Replace Shortcut?")), Some(&body));
    alert.add_response("cancel", &gettextrs::gettext("Cancel"));
    alert.add_response("replace", &gettextrs::gettext("Replace"));
    alert.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    alert.set_close_response("cancel");
    alert.connect_response(None, {
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |_, response| {
            let Some(ui) = ui.upgrade().filter(|_| response == "replace") else {
                return;
            };
            if desktop
                .as_ref()
                .is_some_and(|d| d.release(&conflict).is_ok())
            {
                store_keys(&ui, &id, keys.clone());
            } else {
                ui.toast(adw::Toast::new(&gettextrs::gettext(
                    "Could not set up the shortcut",
                )));
            }
        }
    });
    alert.present(ui.root().as_ref());
}

/// Store `keys` as graph `id`'s trigger. Its own keys run it; the dictation
/// shortcut then runs Nothing rather than it twice.
fn store_keys(ui: &Rc<ProcessingUi>, id: &str, keys: String) {
    let mut processing = ui.processing();
    processing.deactivate(id);
    if let Some(graph) = processing.graph_mut(id) {
        graph.trigger = Some(Trigger::Shortcut { keys: Some(keys) });
        ui.write(&processing);
    }
}

/// Under the greyed clipboard row: turn on what owns the clipboard, then
/// show the menu again with the row live.
fn turn_on_button(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    index: Option<usize>,
    popover: &gtk::Popover,
) -> gtk::Button {
    let button = menu_item(
        &gettextrs::gettext("Turn On Copying"),
        "system-run-symbolic",
        false,
    );
    button.connect_clicked({
        let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
        move |button| {
            button.set_sensitive(false);
            let (ui, id, popover) = (ui.clone(), id.clone(), popover.clone());
            glib::spawn_future_local(async move {
                let components = crate::platform::Platform::current().components();
                let done = crate::platform::enable_clipboard_host(components.as_ref()).await;
                let Some(ui) = ui.upgrade() else { return };
                let Some(graph) = ui.processing().graph(&id).cloned() else {
                    return;
                };
                let clipboard = crate::platform::Platform::current().clipboard();
                match (done, clipboard) {
                    (Ok(()), Ok(())) => {}
                    (Ok(()), Err(_)) => ui.toast(adw::Toast::new(&gettextrs::gettext(
                        "Turned on. Copying starts the next time you log in.",
                    ))),
                    (Err(_), _) => {
                        ui.toast(adw::Toast::new(&gettextrs::gettext("Could not turn it on")))
                    }
                }
                popover.set_child(Some(&sink_menu_with(
                    &ui, &graph, index, &popover, clipboard,
                )));
            });
        }
    });
    button
}

/// Every output a graph can send its text to, as a menu: picking one sets
/// output `index`, or adds one when there is no index.
pub(crate) fn sink_menu(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    index: Option<usize>,
    popover: &gtk::Popover,
) -> gtk::Box {
    let clipboard = crate::platform::Platform::current().clipboard();
    sink_menu_with(ui, graph, index, popover, clipboard)
}

fn sink_menu_with(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    index: Option<usize>,
    popover: &gtk::Popover,
    clipboard: Result<(), graphs_view::ClipboardWhy>,
) -> gtk::Box {
    let list = popover_list();
    let current = index.and_then(|i| graph.outputs.get(i)).map(|o| &o.sink);
    let set = |sink: Sink| {
        let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
        move || {
            if let Some(ui) = ui.upgrade() {
                change(&ui, &id, |graph| {
                    match index.and_then(|i| graph.outputs.get_mut(i)) {
                        Some(output) => output.sink = sink.clone(),
                        None => graph.outputs.push(Output {
                            sink: sink.clone(),
                            steps: Vec::new(),
                        }),
                    }
                });
            }
        }
    };
    for sink in [Sink::Type, Sink::Clipboard, Sink::Captions, Sink::Speak] {
        if !graphs_view::shows_output(graph, &sink) {
            continue;
        }
        let note = match (&sink, clipboard) {
            (Sink::Speak, _) => Some(graphs_view::speak_note()),
            (Sink::Clipboard, Err(why)) => Some(graphs_view::clipboard_why(why)),
            (Sink::Captions, _) if graph.kind != Kind::Captions => {
                Some(graphs_view::captions_sink_note())
            }
            _ => None,
        };
        let item = menu_item_noted(
            &graphs_view::sink(&sink),
            note.as_deref(),
            sink_icon(&sink),
            current == Some(&sink),
        );
        // Typing, files, reading aloud and, where something owns it, the
        // clipboard run today: the rest are shown, not offered.
        let free = graphs_view::sink_free(graph, index, &sink);
        item.set_sensitive(
            free && match sink {
                Sink::Type | Sink::Speak => true,
                Sink::Clipboard => clipboard.is_ok(),
                Sink::Captions => graph.kind == Kind::Captions,
                _ => false,
            },
        );
        let (picked, closing) = (set(sink.clone()), popover.clone());
        item.connect_clicked(move |_| {
            closing.popdown();
            picked();
        });
        list.append(&item);
        if sink == Sink::Clipboard && free {
            if let Err(why) = clipboard {
                if why != graphs_view::ClipboardWhy::Desktop {
                    list.append(&turn_on_button(ui, graph, index, popover));
                }
            }
        }
    }
    // A file the user picks: the pick is also the daemon's access to it.
    // A new file is made by the save chooser, an existing one is added to
    // by the open chooser, so neither ever says "replace" of a file Myna
    // only appends to.
    let free = graphs_view::sink_free(
        graph,
        index,
        &Sink::File {
            path: String::new(),
            grant: None,
        },
    );
    let was = match current {
        Some(Sink::File { path, .. }) => Some(path.clone()),
        _ => None,
    };
    for (label, mode) in [
        (gettextrs::gettext("Save to a New File…"), PickMode::New),
        (
            gettextrs::gettext("Add to an Existing File…"),
            PickMode::Existing,
        ),
    ] {
        let item = menu_item(
            &label,
            if mode == PickMode::New {
                "document-save-symbolic"
            } else {
                "document-open-symbolic"
            },
            false,
        );
        item.set_sensitive(free);
        item.connect_clicked({
            let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
            let was = was.clone();
            move |_| {
                popover.popdown();
                pick_file(&ui, &id, index, was.as_deref(), mode);
            }
        });
        list.append(&item);
    }
    // A file setup may have none: it then saves a text file.
    let removable = graph.outputs.len() > 1 || graph.kind == Kind::File;
    if let Some(i) = index.filter(|_| removable) {
        list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let remove = menu_item(
            &gettextrs::gettext("Remove This Output"),
            "user-trash-symbolic",
            false,
        );
        remove.connect_clicked({
            let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
            move |_| {
                popover.popdown();
                if let Some(ui) = ui.upgrade() {
                    change(&ui, &id, |graph| {
                        if i < graph.outputs.len() {
                            graph.outputs.remove(i);
                        }
                    });
                }
            }
        });
        list.append(&remove);
    }
    match graph.kind {
        Kind::File => list.append(&popover_note(&gettextrs::gettext(
            "A file's text can be copied or saved to a file.",
        ))),
        Kind::Captions => list.append(&popover_note(&gettextrs::gettext(
            "Captions can show on the screen or be saved to a file.",
        ))),
        Kind::Dictation => {}
    }
    list
}

/// Which chooser a file output is picked in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PickMode {
    /// The save chooser: a name for a file that is not there. A name that
    /// is, which the chooser has asked the person to replace, is emptied.
    New,
    /// The open chooser: a file that is there, which is added to.
    Existing,
}

/// Ask for the file: the chooser, then the daemon's access to what it
/// returns. A pick the daemon cannot use is not added.
fn pick_file(
    ui: &std::rc::Weak<ProcessingUi>,
    id: &str,
    index: Option<usize>,
    was: Option<&str>,
    mode: PickMode,
) {
    let Some(strong) = ui.upgrade() else { return };
    let was = was.map(Path::new);
    let dialog = gtk::FileDialog::builder().build();
    if mode == PickMode::New {
        dialog.set_title(&gettextrs::gettext("Save Text to a New File"));
        dialog.set_accept_label(Some(&gettextrs::gettext("Save to This File")));
        dialog.set_initial_name(Some(graphs::DEFAULT_OUTPUT_FILE));
    } else {
        dialog.set_title(&gettextrs::gettext("Add Text to a File"));
        dialog.set_accept_label(Some(&gettextrs::gettext("Add to This File")));
    }
    if let Some(folder) = was.and_then(Path::parent).filter(|p| p.is_absolute()) {
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
    }
    let (ui, id) = (ui.clone(), id.to_owned());
    let window = strong.root().and_downcast::<gtk::Window>();
    let done = move |chosen: Result<gio::File, glib::Error>| {
        // A dismissed chooser is an error that says nothing.
        let Some(path) = chosen.ok().and_then(|f| f.path()) else {
            return;
        };
        glib::spawn_future_local(async move {
            let granted = crate::file_grant::grant(&path, mode == PickMode::New).await;
            file_granted(&ui, &id, index, &path, granted);
        });
    };
    if mode == PickMode::New {
        dialog.save(window.as_ref(), gio::Cancellable::NONE, done);
    } else {
        dialog.open(window.as_ref(), gio::Cancellable::NONE, done);
    }
}

/// Add the picked file as an output when the daemon can open it; otherwise
/// say so and leave the setup as it was.
pub(crate) fn file_granted(
    ui: &std::rc::Weak<ProcessingUi>,
    id: &str,
    index: Option<usize>,
    picked: &Path,
    granted: Result<std::path::PathBuf, crate::file_grant::GrantError>,
) {
    let Some(ui) = ui.upgrade() else { return };
    match granted {
        Ok(grant) => {
            let sink = graphs::picked_file(picked, &grant);
            change(&ui, id, |graph| {
                match index.and_then(|i| graph.outputs.get_mut(i)) {
                    Some(output) => output.sink = sink,
                    None => graph.outputs.push(Output {
                        sink,
                        steps: Vec::new(),
                    }),
                }
            });
        }
        Err(e) => {
            eprintln!("myna-config: file output {picked:?} not granted: {e}");
            // TRANSLATORS: {file} is a file's name; it was not added as an output.
            let said = gettextrs::gettext("Not added: Myna cannot save to {file}");
            let file = picked.file_name().unwrap_or_default().to_string_lossy();
            ui.toast(adw::Toast::new(&said.replace("{file}", &file)));
        }
    }
}

/// Where the text goes; its menu switches it to another output.
fn output_chip(ui: &Rc<ProcessingUi>, graph: &Graph, index: usize, sink: &Sink) -> gtk::MenuButton {
    let label = graphs_view::sink_short(sink);
    let popover = gtk::Popover::new();
    popover.set_child(Some(&sink_menu(ui, graph, Some(index), &popover)));
    let button = gtk::MenuButton::builder()
        .child(&chip_content(&label, Some(sink_icon(sink))))
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "output"])
        .build();
    // TRANSLATORS: an output's chip read aloud; {output} is where text goes.
    let frame = gettextrs::gettext("{output}, output, choose another");
    name_menu(
        &button,
        &frame.replace("{output}", &graphs_view::sink(sink)),
    );
    button
}

/// What a file setup with no output of its own does: it saves a text file.
fn text_file_chip() -> gtk::Box {
    let label = graphs_view::text_file_output();
    let chip = chip_content(&label, Some("document-save-symbolic"));
    chip.add_css_class("chip");
    chip.add_css_class("output");
    chip.set_tooltip_text(Some(&graphs_view::text_file_note()));
    chip
}

/// The chip that adds another output: the same menu, for a new one.
fn add_output_chip(ui: &Rc<ProcessingUi>, graph: &Graph) -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    popover.set_child(Some(&sink_menu(ui, graph, None, &popover)));
    let button = gtk::MenuButton::builder()
        .child(&chip_content(
            &gettextrs::gettext("Add Output"),
            Some("list-add-symbolic"),
        ))
        .popover(&popover)
        .css_classes(["chip", "add"])
        .build();
    // TRANSLATORS: the add-output chip read aloud; {setup} is the setup's name.
    let frame = gettextrs::gettext("Add an output to {setup}");
    name_menu(
        &button,
        &frame.replace("{setup}", &graphs_view::name(graph)),
    );
    button
}

/// Where the audio comes from. The menu lists what the sound server has now,
/// by what the setup can use, and follows it while open; a source that is
/// stored but gone stays on it, flagged.
pub(crate) fn source_chip(ui: &Rc<ProcessingUi>, graph: &Graph) -> gtk::MenuButton {
    source_chip_with(ui, graph, true)
}

pub(crate) fn source_chip_with(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    wrap: bool,
) -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    let button = gtk::MenuButton::builder()
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "source"])
        .build();
    // What was last drawn from, so an unchanged graph redraws nothing.
    let drawn: Rc<RefCell<Option<Option<Vec<myna_audio::AudioNode>>>>> = Rc::default();
    let refresh = Rc::new({
        let (ui, id, kind, stored) = (
            Rc::downgrade(ui),
            graph.id.clone(),
            graph.kind,
            graph.source.clone(),
        );
        let (button, popover, drawn) = (button.downgrade(), popover.downgrade(), drawn);
        move |force: bool| {
            let (Some(ui), Some(button), Some(popover)) =
                (ui.upgrade(), button.upgrade(), popover.upgrade())
            else {
                return;
            };
            let nodes = ui.source_nodes();
            if !force && drawn.borrow().as_ref() == Some(&nodes) {
                return;
            }
            let (label, present) = crate::sources::describe(nodes.as_deref(), &stored);
            // Short on the chip, so a whole graph fits a line. The chip
            // always names its source; not being there is told by the
            // tooltip and the spoken name, never by the label.
            let short = match &stored {
                Source::DefaultMic => gettextrs::gettext("Microphone"),
                Source::Mic { .. } | Source::App { .. } | Source::File => label.clone(),
            };
            button.set_child(Some(&chip_content_with(&short, None, wrap)));
            let said = crate::sources::spoken(&label, present);
            // TRANSLATORS: the source chip read aloud; {source} is where audio comes from.
            let frame = gettextrs::gettext("{source}, source, choose another");
            name_menu(&button, &frame.replace("{source}", &said));
            button.set_tooltip_text(Some(&if present {
                gettextrs::gettext("Where the audio comes from")
            } else {
                crate::sources::not_connected()
            }));
            popover.set_child(Some(&source_list(
                &ui,
                &id,
                &crate::sources::sections(kind, nodes.as_deref(), &stored),
                &stored,
                &popover,
            )));
            *drawn.borrow_mut() = Some(nodes);
        }
    });
    refresh(true);
    popover.connect_show({
        let refresh = refresh.clone();
        move |_| refresh(true)
    });
    // Devices and applications come and go, and the sound server may still
    // be answering when the card is drawn.
    glib::timeout_add_local(std::time::Duration::from_millis(500), {
        let (button, rooted) = (button.downgrade(), std::cell::Cell::new(false));
        move || {
            let Some(button) = button.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if button.root().is_some() {
                rooted.set(true);
            } else if rooted.get() {
                // The card was replaced.
                return glib::ControlFlow::Break;
            }
            refresh(false);
            glib::ControlFlow::Continue
        }
    });
    button
}

/// The menu's lines: a heading per group, an item per source, the setup's
/// own ticked.
fn source_list(
    ui: &Rc<ProcessingUi>,
    id: &str,
    sections: &[crate::sources::Section],
    stored: &Source,
    popover: &gtk::Popover,
) -> gtk::ScrolledWindow {
    let list = popover_list();
    for section in sections {
        list.append(
            &gtk::Label::builder()
                .label(section.group.title())
                .xalign(0.0)
                .css_classes(["dim-label", "source-group"])
                .build(),
        );
        for entry in &section.entries {
            let icon = match section.group {
                crate::sources::Group::Microphones => "audio-input-microphone-symbolic",
                crate::sources::Group::Applications => "applications-multimedia-symbolic",
            };
            let note = (!entry.note.is_empty()).then_some(entry.note.as_str());
            let item = menu_item_noted(&entry.label, note, icon, &entry.source == stored);
            item.connect_clicked({
                let (ui, id, source, popover) = (
                    Rc::downgrade(ui),
                    id.to_owned(),
                    entry.source.clone(),
                    popover.clone(),
                );
                move |_| {
                    popover.popdown();
                    if let Some(ui) = ui.upgrade() {
                        change(&ui, &id, |graph| {
                            crate::graph_edit::retarget(graph, source.clone());
                        });
                    }
                }
            });
            list.append(&item);
        }
    }
    gtk::ScrolledWindow::builder()
        .child(&list)
        .propagate_natural_height(true)
        .max_content_height(360)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
}

/// The speech model: pick another installed one, or open its settings.
pub(crate) fn model_chip(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    _models: &[String],
    _current: Option<&str>,
    name: &str,
) -> gtk::MenuButton {
    model_chip_with(ui, graph, name, true)
}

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
            graph.model.snap.clone(),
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
fn model_list(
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
fn best_pill(text: &str) -> gtk::Label {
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

fn wrap_radio(radio: &gtk::CheckButton) {
    if let Some(label) = radio.last_child().and_downcast::<gtk::Label>() {
        label.set_wrap(true);
        label.set_xalign(0.0);
        label.set_max_width_chars(22);
    }
}

fn model_menu(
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
    let mut group: Option<gtk::CheckButton> = None;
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
        .is_none_or(|c| crate::setup_start::suits_captions(&c.snap));
    // Nothing is connected, so the chip shows the first model the daemon
    // serves: the menu checks the same one.
    let fallback = (!shared && own.is_none() && !choices.iter().any(|c| c.in_use))
        .then(|| ui.models.borrow().first().cloned())
        .flatten();
    // One switch at a time: the others wait until it is done.
    let switching = choices.iter().any(|c| c.switching);
    let spoken = ui.dictated().language;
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
            .map(|c| c.name.clone())
            .unwrap_or_else(|| gettextrs::gettext("No speech model"));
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
        if let Some(note) = choices
            .iter()
            .find(|c| c.in_use)
            .and_then(|c| crate::model_family::cannot_run_on(&c.snap, &spoken))
        {
            line.append(&unsuitable_note(&note));
            describe(radio.upcast_ref(), &note);
        }
        list.append(&line);
    }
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
        let batch = captions && !crate::setup_start::suits_captions(&choice.snap);
        let picked = if shared {
            choice.in_use
        } else {
            own == Some(choice.snap.as_str()) || fallback.as_deref() == Some(choice.snap.as_str())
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
            (None, false) => crate::model_family::cannot_run_on(&choice.snap, &spoken),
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
                crate::plugins_ui::open(&ui, Some(crate::plugins::SPEECH_MODELS));
            }
        }
    });
    list.append(&manage);
    if !shared {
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
    if let Some(hint) = hub.hint() {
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
        if graph.model.snap.as_deref() != Some(snap) {
            graph.model.snap = Some(snap.to_owned());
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
        if graph.model.snap.take().is_some() {
            ui.write(&processing);
        }
    }
}

/// Make `snap` the model every setup naming none runs on.
fn hub_switch(ui: &Rc<ProcessingUi>, snap: &str) {
    if let Some(hub) = ui.model_hub() {
        hub.switch_to(snap);
    }
}

/// Each speech model in use and its memory now, in a line.
fn memory(models: &[String]) -> gtk::Label {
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
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["graph-footer"])
        .build()
}

fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Dictation => "audio-input-microphone-symbolic",
        Kind::Captions => "media-view-subtitles-symbolic",
        Kind::File => "text-x-generic-symbolic",
    }
}

fn sink_icon(sink: &Sink) -> &'static str {
    match sink {
        Sink::Type => "input-keyboard-symbolic",
        Sink::Captions => "media-view-subtitles-symbolic",
        Sink::Clipboard => "edit-copy-symbolic",
        Sink::File { .. } => "document-save-symbolic",
        Sink::Speak => "audio-volume-high-symbolic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed};
    use myna_core::graphs::{GraphStep, Graphs};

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
            assert!(chips(&card, "add").is_empty());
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
                std::iter::successors(w.parent(), |p| p.parent())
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
            assert!(widgets.iter().any(|w| w.is::<gtk::Switch>()));
            assert!(!texts(card.upcast_ref())
                .iter()
                .any(|t| t.contains("not run yet")));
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
            for not in ["Outputs", "Speakers output", "Microphones"] {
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
        fn speech_models(
            &self,
            _ask: crate::backend_ui::AskRemove,
        ) -> Option<crate::ui::SpeechModels> {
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
        let weak: std::rc::Weak<dyn crate::processing_ui::ModelHub> =
            Rc::downgrade(&(hub.clone() as Rc<dyn crate::processing_ui::ModelHub>));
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
            assert!(says.is_empty());
        });
    }

    /// FunASR in use beside Parakeet.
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
        fn speech_models(
            &self,
            _ask: crate::backend_ui::AskRemove,
        ) -> Option<crate::ui::SpeechModels> {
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
            let weak: std::rc::Weak<dyn crate::processing_ui::ModelHub> =
                Rc::downgrade(&(hub.clone() as Rc<dyn crate::processing_ui::ModelHub>));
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
        use crate::processing_ui::tests::{NarrowWindow, NARROW};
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
            let weak: std::rc::Weak<dyn crate::processing_ui::ModelHub> =
                Rc::downgrade(&(hub.clone() as Rc<dyn crate::processing_ui::ModelHub>));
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
            assert!(!models_of(&ui)
                .iter()
                .any(|(_, snap)| snap.as_deref() == Some("myna-whisper")));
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
}
