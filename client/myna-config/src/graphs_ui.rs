//! The Advanced page: a card per graph, its parts as one wrapping flow of
//! chips (source, speech model, steps, outputs) in reading order, so it
//! reads by keyboard and screen reader as it reads by eye. Steps and
//! outputs open the graph's editor; the model chip picks a model or opens
//! the Model tab, since a model's settings are its snap's. Below, the
//! memory each speech model uses now.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::chains::{Chain, Kind, Sink, Source};

use crate::chain_view;
use crate::graphs_view;
use crate::processing_ui::{describe, name_button, ProcessingUi};
use crate::ui::ChipFlow;

/// The open Advanced page and the groups a refresh refills.
pub struct Advanced {
    page: adw::NavigationPage,
    content: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

const CGROUPS: &str = "/sys/fs/cgroup/system.slice";

/// Push the Advanced page.
pub fn open(ui: &Rc<ProcessingUi>) {
    let content = adw::PreferencesPage::new();
    let page = crate::processing_ui::subpage(&gettextrs::gettext("Advanced"), &content);
    page.connect_hidden({
        let ui = Rc::downgrade(ui);
        move |page| {
            let Some(ui) = ui.upgrade() else { return };
            let stack = ui.nav.navigation_stack();
            if (0..stack.n_items()).any(|i| stack.item(i).as_ref() == Some(page.upcast_ref())) {
                return;
            }
            let mut advanced = ui.advanced.borrow_mut();
            if advanced.as_ref().is_some_and(|a| &a.page == page) {
                *advanced = None;
            }
        }
    });
    *ui.advanced.borrow_mut() = Some(Advanced {
        page: page.clone(),
        content,
        groups: RefCell::default(),
    });
    ui.nav.push(&page);
    refresh(ui);
    // Into the page, not left on its scroll pane: the next Tab would go
    // back up to the window's tabs.
    let first = ui
        .advanced
        .borrow()
        .as_ref()
        .and_then(|a| a.groups.borrow().first().cloned());
    if let Some(group) = first {
        group.child_focus(gtk::DirectionType::TabForward);
    }
}

/// Show the graphs as stored, if the page is open.
pub fn refresh(ui: &Rc<ProcessingUi>) {
    let advanced = ui.advanced.borrow();
    let Some(advanced) = advanced.as_ref() else {
        return;
    };
    for group in advanced.groups.borrow_mut().drain(..) {
        advanced.content.remove(&group);
    }
    let processing = ui.processing();
    let active = processing.active().map(|g| g.id.clone());
    let models = ui.models.borrow().clone();

    let graphs = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Your graphs"))
        .build();
    let add = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("list-add-symbolic")
                .label(gettextrs::gettext("Add graph"))
                .build(),
        )
        .valign(gtk::Align::Center)
        .build();
    add.add_css_class("flat");
    add.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.add_chain();
            }
        }
    });
    graphs.set_header_suffix(Some(&add));
    let cards = gtk::Box::new(gtk::Orientation::Vertical, 18);
    for graph in &processing.chains {
        let on = active.as_deref() == Some(graph.id.as_str());
        cards.append(&card(ui, graph, &models, on));
    }
    graphs.add(&cards);
    advanced.content.add(&graphs);

    let mut snaps = models.clone();
    for graph in &processing.chains {
        if let Some(snap) = &graph.model.snap {
            if !snaps.contains(snap) {
                snaps.push(snap.clone());
            }
        }
    }
    let footer = adw::PreferencesGroup::new();
    footer.add(&memory(&snaps));
    advanced.content.add(&footer);
    *advanced.groups.borrow_mut() = vec![graphs, footer];
}

/// The graph's own model snap, or else the one Myna is connected to.
fn model_snap(graph: &Chain, models: &[String]) -> Option<String> {
    graph.model.snap.clone().or_else(|| models.first().cloned())
}

fn model_name(snap: Option<&str>) -> String {
    match snap {
        Some(snap) => crate::model_family::model_family(snap).name,
        None => gettextrs::gettext("No speech model"),
    }
}

/// One graph: icon, name, status and switch over its chips.
fn card(ui: &Rc<ProcessingUi>, graph: &Chain, models: &[String], on: bool) -> gtk::Box {
    let world = ui.world();
    let lines = chain_view::lines(graph, &ui.dictated(), &world);
    let steps = crate::processing_ui::summary(graph, &lines, &world);
    let snap = model_snap(graph, models);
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
        .label(graphs_view::status(graph, on))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();
    titles.append(&title);
    titles.append(&status);
    head.append(&titles);
    if graph.kind != Kind::File {
        let switch = gtk::Switch::builder()
            .active(on)
            .valign(gtk::Align::Center)
            .sensitive(graph.kind == Kind::Dictation)
            .build();
        // TRANSLATORS: the switch on a graph's card; {name} is the graph.
        let frame = gettextrs::gettext("Use {name}");
        switch.update_property(&[gtk::accessible::Property::Label(
            &frame.replace("{name}", &name),
        )]);
        switch.connect_state_set({
            let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
            move |_, state| {
                if let Some(ui) = ui.upgrade() {
                    let mut processing = ui.processing();
                    if processing.activate(state.then_some(id.as_str())) {
                        ui.write(&processing);
                    }
                }
                gtk::glib::Propagation::Proceed
            }
        });
        head.append(&switch);
    }
    card.append(&head);

    let flow = ChipFlow::default();
    flow.append(&source_chip(graph));
    flow.append(&arrow());
    flow.append(&model_chip(ui, graph, models, snap.as_deref(), &model));
    flow.append(&arrow());
    let on_steps: Vec<_> = graph.steps.iter().filter(|s| s.on).collect();
    if on_steps.is_empty() {
        let add = chip(
            &gettextrs::gettext("Add a step"),
            Some("list-add-symbolic"),
            "add",
        );
        opens_editor(ui, &add, &graph.id);
        flow.append(&add);
    }
    for (i, step) in on_steps.iter().enumerate() {
        let label = match step.params.get("to") {
            Some(to) => format!(
                "{} · {}",
                world.label(&step.task),
                chain_view::tongue_name(to)
            ),
            None => world.label(&step.task),
        };
        let chip = chip(&label, None, "step");
        // TRANSLATORS: a step's chip read aloud; {step} is its name, {n} and
        // {count} its place among the graph's steps.
        let frame = gettextrs::gettext("{step}, step {n} of {count}, opens the steps");
        name_button(
            &chip,
            &frame
                .replace("{step}", &label)
                .replace("{n}", &(i + 1).to_string())
                .replace("{count}", &on_steps.len().to_string()),
        );
        opens_editor(ui, &chip, &graph.id);
        flow.append(&chip);
    }
    flow.append(&arrow());
    for output in &graph.outputs {
        let label = graphs_view::sink(&output.sink);
        let chip = chip(&label, Some(sink_icon(&output.sink)), "output");
        // TRANSLATORS: an output's chip read aloud; {output} is where text goes.
        let frame = gettextrs::gettext("{output}, output, opens the steps");
        name_button(&chip, &frame.replace("{output}", &label));
        opens_editor(ui, &chip, &graph.id);
        flow.append(&chip);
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

fn chip_content(label: &str, icon: Option<&str>) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if let Some(icon) = icon {
        let image = gtk::Image::from_icon_name(icon);
        image.set_accessible_role(gtk::AccessibleRole::Presentation);
        content.append(&image);
    }
    content.append(
        &gtk::Label::builder()
            .label(label)
            .wrap(true)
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

fn opens_editor(ui: &Rc<ProcessingUi>, chip: &gtk::Button, id: &str) {
    chip.connect_clicked({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                crate::chain_editor_ui::open(&ui, &id);
            }
        }
    });
}

fn name_menu(button: &gtk::MenuButton, name: &str) {
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    if let Some(inner) = button.first_child() {
        inner.update_property(&[gtk::accessible::Property::Label(name)]);
    }
}

/// Where the audio comes from: today only what the graph has.
fn source_chip(graph: &Chain) -> gtk::MenuButton {
    let label = graphs_view::source(&graph.source);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    let current = gtk::CheckButton::builder()
        .label(&label)
        .active(true)
        .build();
    list.append(&current);
    list.append(
        &gtk::Label::builder()
            .label(gettextrs::gettext("Other sources come with captions"))
            .css_classes(["dim-label"])
            .wrap(true)
            .max_width_chars(30)
            .build(),
    );
    let button = gtk::MenuButton::builder()
        .child(&chip_content(&label, Some(source_icon(&graph.source))))
        .always_show_arrow(true)
        .popover(&gtk::Popover::builder().child(&list).build())
        .css_classes(["chip", "source"])
        .build();
    // TRANSLATORS: the source chip read aloud; {source} is where audio comes from.
    let frame = gettextrs::gettext("{source}, source, choose another");
    name_menu(&button, &frame.replace("{source}", &label));
    button
}

/// The speech model: pick another installed one, or open its settings.
fn model_chip(
    ui: &Rc<ProcessingUi>,
    graph: &Chain,
    models: &[String],
    current: Option<&str>,
    name: &str,
) -> gtk::MenuButton {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    let popover = gtk::Popover::builder().child(&list).build();
    let mut group: Option<gtk::CheckButton> = None;
    for snap in models {
        let radio = gtk::CheckButton::builder()
            .label(model_name(Some(snap)))
            .active(current == Some(snap.as_str()))
            .build();
        radio.set_group(group.as_ref());
        group.get_or_insert_with(|| radio.clone());
        radio.connect_toggled({
            let (ui, id, snap, popover) = (
                Rc::downgrade(ui),
                graph.id.clone(),
                snap.clone(),
                popover.clone(),
            );
            move |radio| {
                let Some(ui) = ui.upgrade().filter(|_| radio.is_active()) else {
                    return;
                };
                popover.popdown();
                let mut processing = ui.processing();
                if let Some(graph) = processing.chain_mut(&id) {
                    if graph.model.snap.as_deref() != Some(snap.as_str()) {
                        graph.model.snap = Some(snap.clone());
                        ui.write(&processing);
                    }
                }
            }
        });
        list.append(&radio);
    }
    let settings = gtk::Button::builder()
        .label(gettextrs::gettext("Model settings"))
        .css_classes(["flat"])
        .build();
    settings.connect_clicked({
        let (ui, popover) = (Rc::downgrade(ui), popover.clone());
        move |_| {
            popover.popdown();
            if let Some(ui) = ui.upgrade() {
                ui.open_model();
            }
        }
    });
    list.append(&settings);
    let button = gtk::MenuButton::builder()
        .child(&chip_content(name, None))
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "model"])
        .build();
    // TRANSLATORS: the model chip read aloud; {model} is the speech model.
    let frame = gettextrs::gettext("{model}, speech model, choose another or open its settings");
    name_menu(&button, &frame.replace("{model}", name));
    button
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
            "A model loads once, however many graphs use it, and lets go of its memory after five minutes unused."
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

fn source_icon(source: &Source) -> &'static str {
    match source {
        Source::DefaultMic | Source::Mic { .. } => "audio-input-microphone-symbolic",
        Source::App { .. } => "application-x-executable-symbolic",
        Source::Output { .. } => "audio-speakers-symbolic",
        Source::File => "folder-symbolic",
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
