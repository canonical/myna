//! The Add Step page: every step that would change what the open chain
//! types, installed or not, under its heading with an example of what it
//! does, searchable, and the way to the installed add-ons. What is offered
//! and in what order is `chain_view`'s.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::chains::Chain;
use myna_core::text_wire::Example;

use crate::chain_view::{self, Offer, State, World};
use crate::processing_ui::{Action, ProcessingUi};

pub struct AddStep {
    pub page: adw::NavigationPage,
    content: adw::PreferencesPage,
    search: gtk::SearchEntry,
    /// The groups below the search entry, replaced on every change.
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

impl AddStep {
    pub fn new(ui: &Rc<ProcessingUi>, chain: &str) -> Rc<Self> {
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
            let (ui, this, chain) = (Rc::downgrade(ui), Rc::downgrade(&this), chain.to_owned());
            move |_| {
                if let (Some(ui), Some(this)) = (ui.upgrade(), this.upgrade()) {
                    if let Some(chain) = ui.processing().chain(&chain).cloned() {
                        this.fill(&ui, &chain, &ui.world());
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
    pub fn reset(&self) {
        self.search.set_text("");
    }

    /// List what could be added to `chain` as it stands.
    pub fn fill(&self, ui: &Rc<ProcessingUi>, chain: &Chain, world: &World) {
        for group in self.groups.borrow_mut().drain(..) {
            self.content.remove(&group);
        }
        let query = self.search.text();
        let mut offers = chain_view::offers(chain, &ui.dictated(), world, &desktop_language());
        let any = !offers.is_empty();
        offers.retain(|offer| chain_view::matches(offer, &query));
        let mut groups = Vec::new();
        for (category, under) in chain_view::grouped(&offers) {
            let group = adw::PreferencesGroup::builder()
                .title(chain_view::category_title(category))
                .build();
            for offer in under {
                group.add(&offer_row(ui, &chain.id, offer, world));
            }
            groups.push(group);
        }
        if offers.is_empty() {
            let (title, subtitle) = if any {
                (
                    gettextrs::gettext("No steps match"),
                    gettextrs::gettext("Try another word"),
                )
            } else {
                (
                    gettextrs::gettext("Nothing more to add"),
                    gettextrs::gettext("No other step would change what this chain types"),
                )
            };
            let none = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .build();
            let group = adw::PreferencesGroup::new();
            group.add(&none);
            groups.push(group);
        }
        let manage = adw::ActionRow::builder()
            .title(gettextrs::gettext("Manage Add-ons"))
            .subtitle(gettextrs::gettext("See what is installed and remove it"))
            .activatable(true)
            .build();
        manage.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        manage.connect_activated({
            let ui = Rc::downgrade(ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    crate::addons_ui::open(&ui);
                }
            }
        });
        let footer = adw::PreferencesGroup::new();
        footer.add(&manage);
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
    let first = names.first().map(|name| name.as_str()).unwrap_or_default();
    let language = first.split(['_', '.', '@']).next().unwrap_or_default();
    language.to_owned()
}

/// "“before” → “after”", a line break shown as a sign.
pub fn example_line(example: &Example) -> String {
    let shown = |text: &str| text.replace('\n', " \u{21b5} ");
    format!(
        "\u{201c}{}\u{201d} \u{2192} \u{201c}{}\u{201d}",
        shown(&example.before),
        shown(&example.after)
    )
}

/// One step: a row that adds it, or one whose add-on is installed first.
fn offer_row(ui: &Rc<ProcessingUi>, chain: &str, offer: &Offer, world: &World) -> adw::ActionRow {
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
    // The first add-on the step needs that is not on this machine.
    let missing = match &offer.line.state {
        State::Needs(components) => components.iter().find(|c| !ui.has_addon(&c.snap)),
        _ => None,
    };
    let Some(missing) = missing else {
        row.set_activatable(true);
        let add = gtk::Image::from_icon_name("list-add-symbolic");
        add.add_css_class("dim-label");
        row.add_suffix(&add);
        row.connect_activated({
            let (ui, chain, step) = (Rc::downgrade(ui), chain.to_owned(), offer.step.clone());
            let at = offer.at;
            move |_| insert(&ui, &chain, at, step.clone())
        });
        return row;
    };
    let snap = missing.snap.clone();
    if ui.busy_with(&snap) {
        row.add_suffix(&ui.meter());
        return row;
    }
    // A step with a language downloads it once chosen; any other needs its
    // model with the add-on.
    let components: Vec<String> = match &offer.line.state {
        State::Needs(all) if !offer.step.params.contains_key("to") => all
            .iter()
            .filter(|c| c.snap == snap && !c.component.is_empty())
            .map(|c| c.component.clone())
            .collect(),
        _ => Vec::new(),
    };
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .sensitive(!ui.busy())
        .build();
    // TRANSLATORS: {step} is a processing step, such as "Translate".
    let name = gettextrs::gettext("Install {step}").replace("{step}", &label);
    crate::processing_ui::name_button(&button, &name);
    let from = crate::addons::addon(&snap).map(|addon| gettextrs::gettext(&addon.name));
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(&snap, Action::Install(components.clone()));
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

fn insert(ui: &Weak<ProcessingUi>, chain: &str, at: usize, step: myna_core::chains::ChainStep) {
    let Some(ui) = ui.upgrade() else { return };
    let mut processing = ui.processing();
    let Some(chain) = processing.chains.iter_mut().find(|c| c.id == chain) else {
        return;
    };
    chain.steps.insert(at.min(chain.steps.len()), step);
    ui.nav.pop();
    ui.write(&processing);
}
