//! The Advanced page: every graph as a card of rows, source, speech model,
//! steps and outputs, top to bottom, so it reads in order by keyboard and
//! screen reader. Steps open the graph's editor; the model opens the Model
//! tab, since a model's settings are its snap's, shared by every graph on
//! it. Below, the memory each speech model uses now.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::chains::{Chain, Kind};

use crate::chain_view;
use crate::graphs_view;
use crate::processing_ui::ProcessingUi;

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
    content.set_description(&gettextrs::gettext(
        "Each graph takes audio from a source, turns it into words with a speech model, runs its steps, then sends the text on.",
    ));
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
    let model = model_name(&models);
    let mut groups = Vec::new();
    for graph in &processing.chains {
        let on = active.as_deref() == Some(graph.id.as_str());
        let group = card(ui, graph, &model, on);
        advanced.content.add(&group);
        groups.push(group);
    }
    let adding = adw::PreferencesGroup::new();
    let add = gtk::Button::builder()
        .label(gettextrs::gettext("New Graph"))
        .halign(gtk::Align::Center)
        .build();
    add.add_css_class("pill");
    add.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.add_chain();
            }
        }
    });
    adding.add(&add);
    advanced.content.add(&adding);
    groups.push(adding);
    let memory = memory_group(&models);
    advanced.content.add(&memory);
    groups.push(memory);
    *advanced.groups.borrow_mut() = groups;
}

fn model_name(models: &[String]) -> String {
    match models.first() {
        Some(snap) => crate::model_family::model_family(snap).name,
        None => gettextrs::gettext("No speech model"),
    }
}

/// One graph: a group titled by its name, a row per part.
fn card(ui: &Rc<ProcessingUi>, graph: &Chain, model: &str, on: bool) -> adw::PreferencesGroup {
    let world = ui.world();
    let lines = chain_view::lines(graph, &ui.dictated(), &world);
    let steps = crate::processing_ui::summary(graph, &lines, &world);
    let state = match (graph.kind, on) {
        (Kind::Dictation, true) => gettextrs::gettext("In use"),
        (Kind::Dictation, false) => gettextrs::gettext("Not in use"),
        _ => gettextrs::gettext("Does not run yet"),
    };
    let mut description = format!("{} · {}", graphs_view::kind(graph.kind), state);
    if graph.modified() {
        description.push_str(" · ");
        description.push_str(&gettextrs::gettext("Modified"));
    }
    let group = adw::PreferencesGroup::builder()
        .title(glib_escape(&graphs_view::name(graph)))
        .description(glib_escape(&description))
        .build();
    group.update_property(&[gtk::accessible::Property::Label(&graphs_view::path(
        graph, model, &steps, on,
    ))]);

    let part = |title: &str, value: &str, icon: &str| {
        // `property` draws the title small above the subtitle: the part's
        // name, then its value.
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(value)
            .use_markup(false)
            .build();
        row.add_css_class("property");
        // GTK 4.14's AT-SPI reads the subtitle relation as empty.
        row.update_property(&[gtk::accessible::Property::Description(value)]);
        let image = gtk::Image::from_icon_name(icon);
        image.set_accessible_role(gtk::AccessibleRole::Presentation);
        row.add_prefix(&image);
        group.add(&row);
        row
    };
    part(
        &gettextrs::gettext("Source"),
        &graphs_view::source(&graph.source),
        "audio-input-microphone-symbolic",
    );
    let model_row = part(
        &gettextrs::gettext("Speech model"),
        model,
        "system-run-symbolic",
    );
    opens(&model_row, &gettextrs::gettext("Open model settings"));
    model_row.connect_activated({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.open_model();
            }
        }
    });
    let steps_row = part(&gettextrs::gettext("Steps"), &steps, "view-list-symbolic");
    opens(&steps_row, &gettextrs::gettext("Edit steps"));
    steps_row.connect_activated({
        let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                crate::chain_editor_ui::open(&ui, &id);
            }
        }
    });
    part(
        &gettextrs::gettext("Output"),
        &graphs_view::outputs(graph),
        "input-keyboard-symbolic",
    );
    group
}

/// Make `row` an activatable link with an arrow, named for what it opens.
fn opens(row: &adw::ActionRow, what: &str) {
    row.set_activatable(true);
    let arrow = gtk::Image::from_icon_name("go-next-symbolic");
    arrow.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.add_suffix(&arrow);
    let value = row.subtitle().unwrap_or_default();
    row.update_property(&[gtk::accessible::Property::Description(&format!(
        "{value}. {what}"
    ))]);
}

/// Each speech model in use and its memory now.
fn memory_group(models: &[String]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Memory"))
        .description(gettextrs::gettext(
            "A speech model loads once, however many graphs use it, and lets go of its memory after five minutes unused.",
        ))
        .build();
    if models.is_empty() {
        group.add(
            &adw::ActionRow::builder()
                .title(gettextrs::gettext("No speech model is connected"))
                .build(),
        );
    }
    for snap in models {
        let used = graphs_view::memory_in_use(Path::new(CGROUPS), snap);
        let value = used.map_or_else(|| gettextrs::gettext("Not running"), graphs_view::bytes);
        let row = adw::ActionRow::builder()
            .title(crate::model_family::model_family(snap).name)
            .use_markup(false)
            .build();
        let label = gtk::Label::new(Some(&value));
        label.add_css_class("numeric");
        label.add_css_class("dim-label");
        row.add_suffix(&label);
        row.update_property(&[gtk::accessible::Property::Description(&value)]);
        group.add(&row);
    }
    group
}

fn glib_escape(text: &str) -> String {
    crate::markup::escape_markup(text)
}
