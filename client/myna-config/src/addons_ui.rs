//! The Manage Add-ons page: each installed add-on with the steps it gives
//! and what it has downloaded, either removable, then the catalog's rest to
//! install. A removal that would stop a chain running asks first, naming
//! the chain.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::addons::{self, Addon, Download};
use crate::chain_view::{self, World};
use crate::processing_ui::{Action, ProcessingUi};

pub struct Manage {
    page: adw::NavigationPage,
    content: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

/// The row that leads to the page.
pub fn entry_row(ui: &Rc<ProcessingUi>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Manage Add-ons"))
        .subtitle(gettextrs::gettext("Install or remove add-ons"))
        .activatable(true)
        .build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row.connect_activated({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                open(&ui);
            }
        }
    });
    row
}

/// Push the page.
pub fn open(ui: &Rc<ProcessingUi>) {
    let content = adw::PreferencesPage::new();
    let page = crate::processing_ui::subpage(&gettextrs::gettext("Manage Add-ons"), &content);
    let manage = Rc::new(Manage {
        page: page.clone(),
        content,
        groups: RefCell::default(),
    });
    *ui.managing.borrow_mut() = Some(manage);
    ui.nav.push(&page);
    refresh(ui);
}

/// Show what is installed now, if the page is open.
pub fn refresh(ui: &Rc<ProcessingUi>) {
    let Some(manage) = ui.managing.borrow().clone() else {
        return;
    };
    for group in manage.groups.borrow_mut().drain(..) {
        manage.content.remove(&group);
    }
    let world = ui.world();
    let (installed, rest): (Vec<_>, Vec<_>) = addons::catalog()
        .iter()
        .partition(|addon| ui.has_addon(&addon.snap));
    let mut groups: Vec<adw::PreferencesGroup> = installed
        .into_iter()
        .map(|addon| group(ui, addon, &world))
        .collect();
    if !rest.is_empty() {
        let available = adw::PreferencesGroup::builder()
            .title(gettextrs::gettext("Available"))
            .build();
        for addon in rest {
            available.add(&available_row(ui, addon));
        }
        groups.push(available);
    }
    for group in &groups {
        manage.content.add(group);
    }
    *manage.groups.borrow_mut() = groups;
    // Hidden pages are forgotten once they leave the stack.
    let stack = ui.nav.navigation_stack();
    let shown =
        (0..stack.n_items()).any(|i| stack.item(i).as_ref() == Some(manage.page.upcast_ref()));
    if !shown {
        *ui.managing.borrow_mut() = None;
    }
}

fn group(ui: &Rc<ProcessingUi>, addon: &'static Addon, world: &World) -> adw::PreferencesGroup {
    let name = gettextrs::gettext(&addon.name);
    let mut about = gettextrs::gettext(&addon.summary);
    if ui.reaches_network(std::iter::once(&addon.snap)) {
        about = format!(
            "{about} {}",
            gettextrs::gettext("It can reach the internet.")
        );
    }
    let group = adw::PreferencesGroup::builder()
        .title(&name)
        .description(about)
        .build();
    if ui.busy_with(&addon.snap) {
        group.set_header_suffix(Some(&gtk::Spinner::builder().spinning(true).build()));
    } else {
        let remove = gtk::Button::builder()
            .label(gettextrs::gettext("Remove"))
            .valign(gtk::Align::Center)
            .sensitive(!ui.busy())
            .build();
        remove.add_css_class("flat");
        // TRANSLATORS: {name} is what is removed, such as "Translation".
        let what = gettextrs::gettext("Remove {name}").replace("{name}", &name);
        crate::processing_ui::name_button(&remove, &what);
        remove.connect_clicked({
            let (ui, name) = (Rc::downgrade(ui), name.clone());
            move |_| ask(&ui, &addon.snap, None, &name)
        });
        group.set_header_suffix(Some(&remove));
    }
    let gives = adw::ActionRow::builder()
        .title(gettextrs::gettext("Steps"))
        .subtitle(steps(addon))
        .subtitle_lines(0)
        .use_markup(false)
        .build();
    gives.add_css_class("property");
    group.add(&gives);
    let served = ui.served.borrow();
    let mut downloads: Vec<(String, Download)> = addons::downloads(&addon.snap, &served)
        .into_iter()
        .map(|download| (title(&download, world), download))
        .collect();
    downloads.sort_by(|a, b| a.0.cmp(&b.0));
    for (title, download) in downloads {
        let row = adw::ActionRow::builder()
            .title(&title)
            .subtitle(gettextrs::gettext("Downloaded model"))
            .use_markup(false)
            .build();
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .valign(gtk::Align::Center)
            .sensitive(!ui.busy())
            .build();
        remove.add_css_class("flat");
        let what = gettextrs::gettext("Remove {name}").replace("{name}", &title);
        remove.set_tooltip_text(Some(&what));
        remove.update_property(&[gtk::accessible::Property::Label(&what)]);
        remove.connect_clicked({
            let (ui, title) = (Rc::downgrade(ui), title.clone());
            let component = download.component.clone();
            move |_| ask(&ui, &addon.snap, Some(component.clone()), &title)
        });
        row.add_suffix(&remove);
        group.add(&row);
    }
    group
}

/// The labels of the steps `addon` gives, in a line.
fn steps(addon: &Addon) -> String {
    let labels: Vec<String> = addon
        .tasks
        .iter()
        .map(|task| gettextrs::gettext(&task.label))
        .collect();
    labels.join(", ")
}

/// An add-on that is not installed: what it gives, and the way to get it.
fn available_row(ui: &Rc<ProcessingUi>, addon: &'static Addon) -> adw::ActionRow {
    let name = gettextrs::gettext(&addon.name);
    // TRANSLATORS: {steps} is a list of processing steps.
    let gives = gettextrs::gettext("Steps: {steps}").replace("{steps}", &steps(addon));
    let row = adw::ActionRow::builder()
        .title(&name)
        .subtitle(format!("{}\n{gives}", gettextrs::gettext(&addon.summary)))
        .subtitle_lines(0)
        .use_markup(false)
        .build();
    if ui.busy_with(&addon.snap) {
        row.add_suffix(&ui.meter());
        return row;
    }
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .sensitive(!ui.busy())
        .build();
    // TRANSLATORS: {name} is an add-on, such as "Translation".
    let what = gettextrs::gettext("Install {name}").replace("{name}", &name);
    crate::processing_ui::name_button(&button, &what);
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(&addon.snap, Action::Install(Vec::new()));
            }
        }
    });
    row.add_suffix(&button);
    row
}

/// "English → Français", or the step a model that keeps the language is
/// for.
fn title(download: &Download, world: &World) -> String {
    match &download.to {
        Some(to) => format!(
            "{} \u{2192} {}",
            chain_view::tongue_name(&download.from),
            chain_view::tongue_name(to)
        ),
        None => format!(
            "{} ({})",
            world.label(&download.task),
            chain_view::tongue_name(&download.from)
        ),
    }
}

/// Remove at once, or ask first when a chain would stop running.
fn ask(ui: &Weak<ProcessingUi>, snap: &'static str, component: Option<String>, name: &str) {
    let Some(ui) = ui.upgrade() else { return };
    let used = addons::used_by(
        &ui.processing(),
        &ui.dictated(),
        &ui.served.borrow(),
        snap,
        component.as_deref(),
    );
    if used.is_empty() {
        ui.change_addon(snap, Action::Remove(component));
        return;
    }
    // TRANSLATORS: {name} is what is removed, such as "Translation".
    let heading = gettextrs::gettext("Remove {name}?").replace("{name}", name);
    // TRANSLATORS: {chains} is a list of chain names.
    let body = gettextrs::gettext("Used by {chains}. Its steps will need a download again.")
        .replace("{chains}", &used.join(", "));
    let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
    dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
    dialog.add_response("remove", &gettextrs::gettext("Remove"));
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(Some("remove"), {
        let ui = Rc::downgrade(&ui);
        move |_, _| {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(snap, Action::Remove(component.clone()));
            }
        }
    });
    dialog.present(Some(&ui.nav));
}
