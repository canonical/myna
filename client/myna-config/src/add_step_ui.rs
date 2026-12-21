//! The Add Step page: every step, installed or not, under its heading with
//! an example of what it does, searchable, one that cannot be added greyed
//! with why, and the way to the installed add-ons. What can be added and in
//! what order is `step_view`'s.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_graphs::graphs::{Graph, GraphStep};
use myna_graphs::text_wire::Example;

use crate::processing_ui::ProcessingUi;
use myna_control::graph_edit::{self, Edit};
use myna_control::step_view::{self, Blocked, Offer, World};

pub(crate) struct AddStep {
    pub page: adw::NavigationPage,
    content: adw::PreferencesPage,
    search: gtk::SearchEntry,
    /// The groups below the search entry, replaced on every change.
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

impl AddStep {
    pub(crate) fn new(ui: &Rc<ProcessingUi>, graph: &str) -> Rc<Self> {
        let search = gtk::SearchEntry::builder()
            .placeholder_text(gettextrs::gettext("Search steps"))
            .hexpand(true)
            .build();
        search.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
            "Search steps",
        ))]);
        let searching = adw::PreferencesGroup::new();
        searching.add(&search);
        let content = adw::PreferencesPage::new();
        content.add(&searching);
        let page = crate::processing_ui::subpage(&gettextrs::gettext("Add Step"), &content);
        let this = Rc::new(Self {
            page,
            content,
            search,
            groups: RefCell::default(),
        });
        this.search.connect_search_changed({
            let (ui, this, graph) = (Rc::downgrade(ui), Rc::downgrade(&this), graph.to_owned());
            move |_| {
                if let (Some(ui), Some(this)) = (ui.upgrade(), this.upgrade()) {
                    if let Some(graph) = ui.processing().graph(&graph).cloned() {
                        this.fill(&ui, &graph, &ui.world());
                    }
                }
            }
        });
        this.page.connect_shown({
            let search = this.search.downgrade();
            move |_| {
                if let Some(search) = search.upgrade() {
                    search.grab_focus();
                }
            }
        });
        this
    }

    /// Start over: an empty search for the next visit.
    pub(crate) fn reset(&self) {
        self.search.set_text("");
    }

    /// List what could be added to `graph` as it stands.
    pub(crate) fn fill(&self, ui: &Rc<ProcessingUi>, graph: &Graph, world: &World) {
        for group in self.groups.borrow_mut().drain(..) {
            self.content.remove(&group);
        }
        let query = self.search.text();
        let mut offers =
            step_view::offers(graph, ui.hearing(graph, world), world, &desktop_language());
        offers.retain(|offer| step_view::matches(offer, &query));
        let mut groups = Vec::new();
        for (category, under) in step_view::grouped(&offers) {
            let group = adw::PreferencesGroup::builder()
                .title(step_view::category_title(category))
                .build();
            for offer in under {
                group.add(&offer_row(ui, &graph.id, offer, world));
            }
            groups.push(group);
        }
        if offers.is_empty() {
            let none = adw::ActionRow::builder()
                .title(gettextrs::gettext("No steps match"))
                .subtitle(gettextrs::gettext("Try another word"))
                .build();
            let group = adw::PreferencesGroup::new();
            group.add(&none);
            groups.push(group);
        }
        let footer = adw::PreferencesGroup::new();
        footer.add(&crate::plugins_ui::entry_row(ui, None));
        groups.push(footer);
        for group in &groups {
            self.content.add(group);
        }
        *self.groups.borrow_mut() = groups;
    }
}

/// The desktop's own language, such as `de`.
fn desktop_language() -> String {
    let names = glib::language_names();
    let first = names.first().map(glib::GString::as_str).unwrap_or_default();
    let language = first.split(['_', '.', '@']).next().unwrap_or_default();
    language.to_owned()
}

/// "“before” → “after”", a line break shown as a sign.
pub(crate) fn example_line(example: &Example) -> String {
    let shown = |text: &str| text.replace('\n', " \u{21b5} ");
    format!(
        "\u{201c}{}\u{201d} \u{2192} \u{201c}{}\u{201d}",
        shown(&example.before),
        shown(&example.after)
    )
}

/// One step: a row that adds it, or one whose add-on is installed first.
fn offer_row(ui: &Rc<ProcessingUi>, graph: &str, offer: &Offer, world: &World) -> adw::ActionRow {
    let label = world.label(&offer.task.task);
    let mut subtitle = gettextrs::gettext(&offer.task.description);
    if let Some(example) = &offer.task.example {
        subtitle = format!("{subtitle}\n{}", example_line(example));
    }
    let row = adw::ActionRow::builder()
        .title(&label)
        .subtitle(&subtitle)
        .subtitle_lines(0)
        .use_markup(false)
        .build();
    let place = match &offer.add {
        Ok(place) => place,
        Err(why) => {
            let why = match why {
                Blocked::InGraph => gettextrs::gettext("Already added"),
                Blocked::NoEffect => gettextrs::gettext("No effect here"),
            };
            let why = gtk::Label::new(Some(&why));
            why.add_css_class("caption");
            row.add_suffix(&why);
            row.add_css_class("blocked");
            row.update_state(&[gtk::accessible::State::Disabled(true)]);
            return row;
        }
    };
    let Some(install) = graph_edit::offer_install(place, |snap| ui.has_addon(snap)) else {
        row.set_activatable(true);
        let add = gtk::Image::from_icon_name("list-add-symbolic");
        add.add_css_class("dim-label");
        row.add_suffix(&add);
        row.connect_activated({
            let (ui, graph, step) = (Rc::downgrade(ui), graph.to_owned(), place.step.clone());
            let at = place.at;
            move |_| insert(&ui, &graph, at, step.clone())
        });
        return row;
    };
    if let Some(status) = ui.step_status(&install.provider, &label) {
        row.add_suffix(&status);
        return row;
    }
    if !crate::ui::capabilities::can_install_providers() {
        row.add_suffix(&crate::ui::capabilities::not_installed());
        return row;
    }
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .build();
    // TRANSLATORS: {step} is a processing step, such as "Translate".
    let name = gettextrs::gettext("Install {step}").replace("{step}", &label);
    crate::processing_ui::name_button(&button, &name);
    let from =
        myna_control::addons::addon(&install.provider).map(|addon| gettextrs::gettext(&addon.name));
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.run_install(&label, install.clone());
            }
        }
    });
    // Several steps come in one add-on: say which one the button installs.
    let install = gtk::Box::new(gtk::Orientation::Vertical, 2);
    install.set_valign(gtk::Align::Center);
    install.append(&button);
    if let Some(from) = from {
        let caption = gtk::Label::new(Some(&from));
        caption.add_css_class("caption");
        caption.add_css_class("dim-label");
        install.append(&caption);
    }
    row.add_suffix(&install);
    row
}

fn insert(ui: &Weak<ProcessingUi>, graph: &str, at: usize, step: GraphStep) {
    if let Some(page) = ui.upgrade() {
        page.nav().pop();
    }
    crate::graph_editor_ui::edit(ui, graph, Edit::Add { at, step });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed, waiting_notes};
    use myna_graphs::graphs::Graphs;

    /// A step whose add-on is not installed offers Install; pressed while
    /// another install runs it waits, and its row says so.
    #[test]
    fn a_step_to_install_waits_its_turn_and_the_row_says_so() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) = installed(&Graphs::shipped());
            let graph = ui.processing().graphs[0].clone();
            let world = ui.world();
            let add = AddStep::new(&ui, &graph.id);
            *ui.busy.borrow_mut() = Some("myna-translation".into());
            add.fill(&ui, &graph, &world);
            let mut inside = Vec::new();
            all(add.content.upcast_ref(), &mut inside);
            let press = inside
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Button>())
                .find(|b| b.label().as_deref() == Some("Install"))
                .expect("a step that needs its add-on");
            assert!(press.is_sensitive());
            press.emit_clicked();
            assert!(ui.requested.borrow().is_empty(), "not started meanwhile");
            assert_eq!(ui.queued.borrow().len(), 1, "the press is kept");
            add.fill(&ui, &graph, &world);
            assert!(
                waiting_notes(add.content.upcast_ref()) >= 1,
                "the row says it waits"
            );
        });
    }
}
