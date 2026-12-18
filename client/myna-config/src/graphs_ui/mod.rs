//! The Advanced page: a card per graph, its parts as one wrapping flow of
//! chips (source, speech model, steps, outputs) in reading order, so it
//! reads by keyboard and screen reader as it reads by eye. Steps and
//! outputs open the graph's editor; the model chip picks a model or opens
//! Model Settings, since a model's settings are its snap's. Below, the
//! memory each speech model uses now.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_graphs::graphs::{Graph, Kind};

use crate::graphs_view;
use crate::processing_ui::ProcessingUi;

mod cards;
mod chips;
mod models;
mod outputs;
mod sources;
mod start;

use cards::card;
pub(crate) use cards::{choose_file_button, dictation_switch, memory};
pub(crate) use chips::{change, menu_item_noted, name_menu, popover_list};
pub(crate) use models::model_chip_with;
#[cfg(test)]
pub(crate) use models::pick_model;
pub(crate) use outputs::sink_menu;
pub(crate) use sources::source_chip_with;
pub(crate) use start::trigger_chip_with;

/// An open Advanced page and the groups a refresh refills.
#[derive(Debug)]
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
    if let Some(notice) = ui.newer_setups_notice() {
        graphs.set_description(Some(&notice));
        advanced.content.append(&graphs);
        advanced.groups.borrow_mut().push(graphs);
        return;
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

#[cfg(test)]
mod tests;
