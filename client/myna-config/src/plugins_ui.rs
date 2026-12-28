//! The Plugins page: every plugin of the catalog by category, speech
//! models, the plugins that give steps and the voices alike, each to
//! install or remove. A removal that would stop a setup running asks first, naming
//! the setup.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::backend_ui::TakesOver;
use crate::processing_ui::{Action, ProcessingUi};
use myna_control::addons::{self, Addon, Download};
use myna_control::plugins;
use myna_control::step_view::{self, World};
use myna_control::voices;

#[expect(
    clippy::struct_field_names,
    reason = "root NavigationPage widget field is naturally named page"
)]
pub(crate) struct Page {
    page: adw::NavigationPage,
    content: adw::PreferencesPage,
    /// The page's groups, each with the rows it holds, kept from one refresh
    /// to the next.
    sections: RefCell<Vec<Section>>,
    /// Each add-on's row, kept while what it shows is unchanged.
    slots: RefCell<std::collections::HashMap<String, Slot>>,
    /// The voices' rows, with what they were built from.
    voices: RefCell<Option<(String, Vec<adw::ActionRow>)>>,
    /// The memory footer and its group.
    footer: RefCell<Option<(adw::PreferencesGroup, gtk::Widget)>>,
    /// The category listed first.
    first: Option<String>,
    /// The speech models, which keep their own rows current.
    speech: RefCell<Option<crate::ui::SpeechModels>>,
}

/// A group of the page and the rows it holds now.
struct Section {
    category: String,
    group: adw::PreferencesGroup,
    rows: Vec<adw::PreferencesRow>,
}

/// An add-on's row as it shows now. The page keeps it, buttons and all, for
/// as long as what it shows does not change, so a press that lands as the
/// daemon restarts and its answers come back still lands on the button the
/// person saw.
struct Slot {
    row: adw::PreferencesRow,
    nest: Option<adw::ExpanderRow>,
    /// What the row itself shows: its kind and its text.
    key: String,
    /// What its button is: installing, removing or waiting on a change.
    state: String,
    /// That button, kept across a row that is built again.
    button: Option<gtk::Widget>,
    /// The models inside it, and what they were built from.
    nested: Vec<adw::ActionRow>,
    nested_key: String,
}

/// The row that leads to the page, at the speech models.
pub(crate) fn entry_row(ui: &Rc<ProcessingUi>, category: Option<&str>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Manage Plugins"))
        .subtitle(gettextrs::gettext(
            "Install or remove speech models and more",
        ))
        .activatable(true)
        .build();
    row.add_suffix(&crate::ui::chevron());
    row.connect_activated({
        let (ui, category) = (Rc::downgrade(ui), category.map(str::to_owned));
        move |_| {
            if let Some(ui) = ui.upgrade() {
                open(&ui, category.as_deref());
            }
        }
    });
    row
}

/// Push the page with `category` listed first, or the speech models.
pub(crate) fn open(ui: &Rc<ProcessingUi>, category: Option<&str>) {
    let content = adw::PreferencesPage::new();
    let page = crate::processing_ui::subpage(&gettextrs::gettext("Plugins"), &content);
    let shown = Rc::new(Page {
        page: page.clone(),
        content,
        sections: RefCell::default(),
        slots: RefCell::default(),
        voices: RefCell::default(),
        footer: RefCell::default(),
        first: category.map(str::to_owned),
        speech: RefCell::default(),
    });
    *ui.managing.borrow_mut() = Some(shown);
    ui.nav().push(&page);
    refresh(ui);
}

/// The speech models' controls, asking before one that a setup uses goes.
fn speech_models(ui: &Rc<ProcessingUi>) -> Option<crate::ui::SpeechModels> {
    let ask: crate::backend_ui::AskRemove = {
        let ui = Rc::downgrade(ui);
        Rc::new(move |snap, takes_over, remove| {
            let Some(ui) = ui.upgrade() else { return };
            let name = myna_control::model_family::model_family(snap).name;
            let body = removal_note(&ui.processing().graphs, snap, &takes_over);
            confirm(&ui, &name, body.as_deref(), remove);
        })
    };
    let list = ui.model_hub()?.speech_models(ask)?;
    list.set_title(&plugins::title(plugins::SPEECH_MODELS));
    Some(list)
}

/// What removing the speech model `snap` does to `graphs`, to agree to; none
/// when it does nothing.
fn removal_note(
    graphs: &[myna_graphs::graphs::Graph],
    snap: &str,
    takes_over: &TakesOver,
) -> Option<String> {
    let named = |model: Option<&str>| {
        graphs
            .iter()
            .filter(|graph| graph.model.provider.as_deref() == model)
            .map(|graph| graph.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (follow, name_it) = (named(None), named(Some(snap)));
    let next = match takes_over {
        TakesOver::Unchanged => None,
        TakesOver::Model(model) if follow.is_empty() => {
            // TRANSLATORS: {model} is a speech model, such as "Whisper".
            Some(gettextrs::gettext("Myna will use {model} instead.").replace("{model}", model))
        }
        TakesOver::Model(model) => Some(
            // TRANSLATORS: {model} is a speech model, such as "Whisper", {chains} a list of setup names.
            gettextrs::gettext("Myna will use {model} instead, for {chains}.")
                .replace("{model}", model)
                .replace("{chains}", &follow),
        ),
        TakesOver::Nothing => Some(gettextrs::gettext(
            "It is the only speech model installed. Myna cannot hear you until you install one.",
        )),
    };
    let broken = (!name_it.is_empty()).then(|| {
        // TRANSLATORS: {chains} is a list of setup names.
        gettextrs::gettext("Used by {chains}. It will need a download again.")
            .replace("{chains}", &name_it)
    });
    let notes: Vec<String> = next.into_iter().chain(broken).collect();
    (!notes.is_empty()).then(|| notes.join("\n\n"))
}

/// The memory line at the foot of the page, read again.
fn show_footer(ui: &Rc<ProcessingUi>, manage: &Page) {
    // Include models named by any kind of setup, not just dictation.
    let mut snaps = ui.models.borrow().clone();
    for graph in &ui.processing().graphs {
        if let Some(snap) = &graph.model.provider
            && !snaps.contains(snap)
        {
            snaps.push(snap.clone());
        }
    }
    let memory = crate::graphs_ui::memory(&snaps).upcast::<gtk::Widget>();
    let mut footer = manage.footer.borrow_mut();
    if let Some((group, shown)) = footer.as_mut() {
        group.remove(&*shown);
        group.add(&memory);
        *shown = memory;
    } else {
        let group = adw::PreferencesGroup::new();
        group.add(&memory);
        manage.content.add(&group);
        *footer = Some((group, memory));
    }
}

/// Show what is installed now, if the page is open. Rows that show the same
/// as before stay the widgets they were.
pub(crate) fn refresh(ui: &Rc<ProcessingUi>) {
    let Some(manage) = ui.managing.borrow().clone() else {
        return;
    };
    if manage.speech.borrow().is_none() {
        *manage.speech.borrow_mut() = speech_models(ui);
    }
    let world = ui.world();
    let mut entries: Vec<(String, Option<&'static Addon>)> = addons::catalog()
        .iter()
        .map(|addon| (addon.category.clone(), Some(addon)))
        .collect();
    if manage.speech.borrow().is_some() {
        entries.push((plugins::SPEECH_MODELS.to_owned(), None));
    }
    entries.push((plugins::VOICES.to_owned(), None));
    let grouped = plugins::grouped(entries, manage.first.as_deref());
    // The speech models appearing late, or another category coming first,
    // changes the groups themselves: build them again, keeping their rows.
    let same_groups = {
        let sections = manage.sections.borrow();
        sections.len() == grouped.len()
            && sections
                .iter()
                .zip(&grouped)
                .all(|(section, (category, _))| section.category == *category)
    };
    if !same_groups {
        for section in manage.sections.borrow_mut().drain(..) {
            for row in &section.rows {
                section.group.remove(row);
            }
            manage.content.remove(&section.group);
        }
        if let Some((footer, _)) = manage.footer.borrow_mut().take() {
            manage.content.remove(&footer);
        }
    }
    let mut slots = std::mem::take(&mut *manage.slots.borrow_mut());
    let mut kept = std::collections::HashMap::new();
    for (index, (category, members)) in grouped.into_iter().enumerate() {
        if manage.sections.borrow().len() <= index {
            let speech = manage.speech.borrow().clone();
            let group = match speech.filter(|_| category == plugins::SPEECH_MODELS) {
                Some(speech) => speech.upcast::<adw::PreferencesGroup>(),
                None => adw::PreferencesGroup::builder()
                    .title(plugins::title(&category))
                    .build(),
            };
            manage.content.add(&group);
            manage.sections.borrow_mut().push(Section {
                category: category.clone(),
                group,
                rows: Vec::new(),
            });
        }
        let mut wanted: Vec<adw::PreferencesRow> = Vec::new();
        for addon in members.into_iter().flatten() {
            let slot = plugin_row(ui, addon, &world, slots.remove(&addon.provider));
            wanted.push(slot.row.clone());
            kept.insert(addon.provider.clone(), slot);
        }
        if category == plugins::VOICES {
            let rows = voice_rows(ui, &manage);
            wanted.extend(rows.into_iter().map(Cast::upcast));
        }
        let mut sections = manage.sections.borrow_mut();
        let Some(section) = sections.get_mut(index) else {
            continue;
        };
        if section.rows != wanted {
            for row in &section.rows {
                section.group.remove(row);
            }
            for row in &wanted {
                section.group.add(row);
            }
            section.rows = wanted;
        }
    }
    *manage.slots.borrow_mut() = kept;
    show_footer(ui, &manage);
    // Hidden pages are forgotten once they leave the stack.
    if !ui.pushed(&manage.page) {
        *ui.managing.borrow_mut() = None;
    }
}

/// The button that removes `addon`, named `name`, asking first when a setup
/// uses it.
fn remove_button(ui: &Rc<ProcessingUi>, addon: &'static Addon, name: &str) -> gtk::Button {
    let remove = gtk::Button::builder()
        .label(gettextrs::gettext("Remove"))
        .valign(gtk::Align::Center)
        .build();
    remove.add_css_class("destructive-action");
    // TRANSLATORS: {name} is what is removed, such as "Translation".
    let what = gettextrs::gettext("Remove {name}").replace("{name}", name);
    crate::processing_ui::name_button(&remove, &what);
    remove.connect_clicked({
        let (ui, name) = (Rc::downgrade(ui), name.to_owned());
        move |_| ask(&ui, &addon.provider, None, &name)
    });
    remove
}

/// `slot`, its row kept, with the models inside it as `downloads` say.
fn with_models(
    ui: &Rc<ProcessingUi>,
    addon: &'static Addon,
    mut slot: Slot,
    downloads: Vec<(String, Download, bool)>,
    nested_key: String,
) -> Slot {
    let Some(nest) = slot.nest.clone() else {
        return slot;
    };
    if slot.nested_key == nested_key {
        return slot;
    }
    for row in slot.nested.drain(..) {
        nest.remove(&row);
    }
    slot.nested = downloads
        .into_iter()
        .map(|(title, download, have)| model_row(ui, addon, &title, download, have))
        .collect();
    for row in &slot.nested {
        nest.add_row(row);
    }
    slot.nested_key = nested_key;
    slot
}

/// `addon`'s row: what it gives and its button, then each model it has
/// downloaded, removable on its own, or lacks, to install. The `old` row is
/// kept, with its buttons, while what it shows is the same; the models in it
/// are replaced alone when they change.
fn plugin_row(
    ui: &Rc<ProcessingUi>,
    addon: &'static Addon,
    world: &World,
    old: Option<Slot>,
) -> Slot {
    let name = gettextrs::gettext(&addon.name);
    let mut about = gettextrs::gettext(&addon.summary);
    if ui.reaches_network(std::iter::once(&addon.provider)) {
        about = format!(
            "{about} {}",
            gettextrs::gettext("It can reach the internet.")
        );
    }
    // TRANSLATORS: {steps} is a list of processing steps.
    let gives = gettextrs::gettext("Steps: {steps}").replace("{steps}", &steps(addon));
    let subtitle = format!("{about}\n{gives}");
    let busy = ui.working_on(&addon.provider);
    let installed = ui.has_addon(&addon.provider);
    let mut downloads: Vec<(String, Download, bool)> = if installed && !busy {
        let served = ui.served.borrow();
        let have = addons::downloads(&addon.provider, &served).into_iter();
        let lack = addons::missing(&addon.provider, &served).into_iter();
        have.map(|download| (download, true))
            .chain(lack.map(|download| (download, false)))
            .map(|(download, have)| (title(&download, world), download, have))
            .collect()
    } else {
        Vec::new()
    };
    downloads.sort_by(|a, b| a.0.cmp(&b.0));
    // A plugin holds its models, open so they show at once.
    let nested_key = downloads
        .iter()
        .map(|(title, download, have)| format!("{title}|{}|{have}", download.component))
        .collect::<Vec<_>>()
        .join("\n");
    let key = format!("{}|{subtitle}", downloads.is_empty());
    let state = format!(
        "{busy}|{}|{installed}|{}",
        busy && ui.removing.get(),
        crate::ui::capabilities::can_install_providers()
    );
    let kept = old
        .as_ref()
        .filter(|slot| slot.state == state && !busy)
        .and_then(|slot| slot.button.clone());
    // A daemon that is away serves nothing, and its return fills the list
    // again: the row stays as it was meanwhile, as a reparented button
    // loses the press it was given.
    let away = ui.served.borrow().is_empty();
    if let Some(slot) = old.filter(|slot| (away || slot.key == key) && slot.state == state) {
        if away {
            return slot;
        }
        return with_models(ui, addon, slot, downloads, nested_key);
    }
    let (row, nest) = if downloads.is_empty() {
        let row = adw::ActionRow::builder()
            .title(&name)
            .subtitle(&subtitle)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        (row.upcast::<adw::PreferencesRow>(), None)
    } else {
        let row = adw::ExpanderRow::builder()
            .title(&name)
            .subtitle(&subtitle)
            .subtitle_lines(0)
            .use_markup(false)
            .expanded(true)
            .build();
        (row.clone().upcast::<adw::PreferencesRow>(), Some(row))
    };
    // The button the person saw stays the button, though the row around it
    // is another kind now: a press on it still lands.
    let button: Option<gtk::Widget> = kept
        .inspect(WidgetExt::unparent)
        .or_else(|| fresh_button(ui, addon, &name, busy, installed));
    if let Some(button) = &button {
        match (&nest, row.downcast_ref::<adw::ActionRow>()) {
            (Some(nest), _) => nest.add_suffix(button),
            (None, Some(row)) if busy => {
                crate::ui::narrow::stack_when_narrow(row, std::slice::from_ref(button), |_| {});
            }
            (None, Some(row)) => row.add_suffix(button),
            (None, None) => unreachable!("a plugin's row is an action or expander row"),
        }
    }
    let slot = Slot {
        row,
        nest,
        key,
        state,
        button,
        nested: Vec::new(),
        nested_key: String::new(),
    };
    if installed && !busy {
        return with_models(ui, addon, slot, downloads, nested_key);
    }
    slot
}

/// The control of an add-on's row for what is happening to it: its progress,
/// the install button, or the remove button.
fn fresh_button(
    ui: &Rc<ProcessingUi>,
    addon: &'static Addon,
    name: &str,
    busy: bool,
    installed: bool,
) -> Option<gtk::Widget> {
    if busy {
        Some(ui.status_for(&addon.provider))
    } else if !installed {
        Some(install_button(ui, addon, name, Vec::new()))
    } else if crate::ui::capabilities::can_install_providers() {
        Some(remove_button(ui, addon, name).upcast())
    } else {
        None
    }
}

/// The row of a model inside `addon`'s: one it has, with a button that
/// removes it, or one a step of it lacks, with a button that installs it.
fn model_row(
    ui: &Rc<ProcessingUi>,
    addon: &'static Addon,
    title: &str,
    download: Download,
    have: bool,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(if have {
            gettextrs::gettext("Downloaded model")
        } else {
            gettextrs::gettext("Needs a model to work")
        })
        .use_markup(false)
        .build();
    if !have {
        row.add_suffix(&install_button(ui, addon, title, vec![download.component]));
        return row;
    }
    if !crate::ui::capabilities::can_install_providers() {
        return row;
    }
    let remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .valign(gtk::Align::Center)
        .build();
    remove.add_css_class("flat");
    let what = gettextrs::gettext("Remove {name}").replace("{name}", title);
    remove.set_tooltip_text(Some(&what));
    remove.update_property(&[gtk::accessible::Property::Label(&what)]);
    remove.connect_clicked({
        let (ui, title) = (Rc::downgrade(ui), title.to_owned());
        move |_| {
            ask(
                &ui,
                &addon.provider,
                Some(download.component.clone()),
                &title,
            );
        }
    });
    row.add_suffix(&remove);
    row
}

/// The voice snap's row, then a row per voice it offers. Each voice
/// installs with the snap, which alone reads nothing; once Myna is connected
/// to it, the voices it serves are removable one by one.
/// The voices' rows: kept while what they show is the same, built again
/// when it changes.
fn voice_rows(ui: &Rc<ProcessingUi>, manage: &Page) -> Vec<adw::ActionRow> {
    let standing = ui
        .standings
        .borrow()
        .get(voices::SNAP)
        .copied()
        .unwrap_or_default();
    let key = format!(
        "{standing:?}|{}|{}|{}",
        ui.working_on(voices::SNAP),
        crate::ui::capabilities::can_install_providers()
            && crate::ui::capabilities::can_switch_connections(),
        ui.voices
            .borrow()
            .iter()
            .map(|voice| voice.id.as_str())
            .collect::<Vec<_>>()
            .join(",")
    );
    let mut shown = manage.voices.borrow_mut();
    if let Some((old, rows)) = shown.as_ref()
        && *old == key
    {
        return rows.clone();
    }
    let rows = build_voices(ui);
    *shown = Some((key, rows.clone()));
    rows
}

fn build_voices(ui: &Rc<ProcessingUi>) -> Vec<adw::ActionRow> {
    let mut rows = Vec::new();
    let standing = ui
        .standings
        .borrow()
        .get(voices::SNAP)
        .copied()
        .unwrap_or_default();
    let busy = ui.working_on(voices::SNAP);
    let unconnected = standing.installed && !standing.connected;
    let name = gettextrs::gettext("Piper Voices");
    let mut about = gettextrs::gettext("Reads text aloud for the setups that speak, offline.");
    if unconnected {
        about = format!(
            "{about} {}",
            gettextrs::gettext("Myna is not connected to it.")
        );
    }
    let row = adw::ActionRow::builder()
        .title(&name)
        .subtitle(&about)
        .subtitle_lines(0)
        .use_markup(false)
        .build();
    rows.push(row.clone());
    if busy {
        crate::ui::narrow::stack_when_narrow(&row, &[ui.status_for(voices::SNAP)], |_| {});
    } else if unconnected && crate::ui::capabilities::can_switch_connections() {
        let connect = button(
            ui,
            &gettextrs::gettext("Connect"),
            Action::Install(Vec::new()),
        );
        // TRANSLATORS: {name} is a plugin, such as "Piper Voices".
        let what = gettextrs::gettext("Connect {name}").replace("{name}", &name);
        crate::processing_ui::name_button(&connect, &what);
        row.add_suffix(&connect);
    } else if standing.installed && crate::ui::capabilities::can_install_providers() {
        let remove = button(ui, &gettextrs::gettext("Remove"), Action::Remove(None));
        remove.add_css_class("destructive-action");
        let what = gettextrs::gettext("Remove {name}").replace("{name}", &name);
        crate::processing_ui::name_button(&remove, &what);
        row.add_suffix(&remove);
    }
    let served = ui.voices.borrow().clone();
    for offer in &voices::OFFERS {
        let language = offer.language.split('-').next().unwrap_or_default();
        let title = format!("{} ({})", offer.name, step_view::tongue_name(language));
        let have = standing.connected && served.iter().any(|v| v.id == offer.id);
        let row = adw::ActionRow::builder()
            .title(&title)
            .use_markup(false)
            .build();
        if have {
            row.set_subtitle(&gettextrs::gettext("Installed voice"));
        }
        rows.push(row.clone());
        if busy || unconnected || !crate::ui::capabilities::can_install_providers() {
            continue;
        }
        let component = offer.component.to_owned();
        let (control, what) = if have {
            let remove = button(
                ui,
                &gettextrs::gettext("Remove"),
                Action::Remove(Some(component)),
            );
            remove.add_css_class("flat");
            // TRANSLATORS: {name} is what is removed, such as "Translation".
            (remove, gettextrs::gettext("Remove {name}"))
        } else {
            let install = button(
                ui,
                &gettextrs::gettext("Install"),
                Action::Install(vec![component]),
            );
            // TRANSLATORS: {name} is a plugin, such as "Translation".
            (install, gettextrs::gettext("Install {name}"))
        };
        crate::processing_ui::name_button(&control, &what.replace("{name}", &title));
        row.add_suffix(&control);
    }
    rows
}

/// A button labelled `label` that asks for `action` on the voice snap.
fn button(ui: &Rc<ProcessingUi>, label: &str, action: Action) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .build();
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(voices::SNAP, action.clone());
            }
        }
    });
    button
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

/// The button that installs `components` of `addon`, or with none the
/// add-on alone; `name` is what it installs.
fn install_button(
    ui: &Rc<ProcessingUi>,
    addon: &'static Addon,
    name: &str,
    components: Vec<String>,
) -> gtk::Widget {
    if !crate::ui::capabilities::can_install_providers() {
        return crate::ui::capabilities::not_installed().upcast();
    }
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .build();
    // TRANSLATORS: {name} is a plugin, such as "Translation".
    let what = gettextrs::gettext("Install {name}").replace("{name}", name);
    crate::processing_ui::name_button(&button, &what);
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(&addon.provider, Action::Install(components.clone()));
            }
        }
    });
    button.upcast()
}

/// "English → Français", or the step a model that keeps the language is
/// for.
fn title(download: &Download, world: &World) -> String {
    match &download.to {
        Some(to) => format!(
            "{} \u{2192} {}",
            step_view::tongue_name(&download.from),
            step_view::tongue_name(to)
        ),
        None => format!(
            "{} ({})",
            world.label(&download.task),
            step_view::tongue_name(&download.from)
        ),
    }
}

/// Remove at once, or ask first when a graph would stop running.
fn ask(ui: &Weak<ProcessingUi>, snap: &'static str, component: Option<String>, name: &str) {
    let Some(ui) = ui.upgrade() else { return };
    let used = addons::used_by(
        &ui.processing(),
        &ui.dictated(),
        &ui.served.borrow(),
        snap,
        component.as_deref(),
    );
    gtk::glib::g_message!(
        crate::LOG_DOMAIN,
        "plugins: remove {snap} {component:?} asked, used by {} setups",
        used.len()
    );
    let remove: Box<dyn FnOnce()> = {
        let ui = Rc::downgrade(&ui);
        Box::new(move || {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(snap, Action::Remove(component));
            }
        })
    };
    // TRANSLATORS: {chains} is a list of setup names.
    let note = gettextrs::gettext("Used by {chains}. Its steps will need a download again.")
        .replace("{chains}", &used.join(", "));
    confirm(&ui, name, (!used.is_empty()).then_some(&*note), remove);
}

/// Run `remove` at once, or when the user agrees to what `note` says it does.
fn confirm(ui: &Rc<ProcessingUi>, name: &str, note: Option<&str>, remove: Box<dyn FnOnce()>) {
    let Some(note) = note else {
        remove();
        return;
    };
    // TRANSLATORS: {name} is what is removed, such as "Translation".
    let heading = gettextrs::gettext("Remove {name}?").replace("{name}", name);
    let dialog = adw::AlertDialog::new(Some(&heading), Some(note));
    dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
    dialog.add_response("remove", &gettextrs::gettext("Remove"));
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let remove = RefCell::new(Some(remove));
    dialog.connect_response(Some("remove"), move |_, _| {
        if let Some(remove) = remove.take() {
            remove();
        }
    });
    dialog.present(Some(&ui.nav()));
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed};
    use crate::processing_ui::{ModelChoice, ModelHub};
    use myna_control::text_install::Standing;
    use myna_control::voices;
    use myna_graphs::graphs::Graphs;

    /// A hub whose Speech Models list is one row with a Remove button that
    /// asks, as the real rows do.
    pub(crate) struct Hub {
        asked: Rc<RefCell<Vec<String>>>,
    }

    impl ModelHub for Hub {
        fn choices(&self) -> Vec<ModelChoice> {
            Vec::new()
        }
        fn switch_to(&self, _snap: &str) {}
        fn connect(&self, _snap: &str) {}
        fn speech_models(
            &self,
            ask: crate::backend_ui::AskRemove,
        ) -> Option<crate::ui::SpeechModels> {
            let list = crate::ui::SpeechModels::new();
            let row = adw::ActionRow::builder().title("Whisper").build();
            let remove = gtk::Button::with_label("Remove");
            remove.connect_clicked({
                let asked = Rc::clone(&self.asked);
                move |_| {
                    let asked = Rc::clone(&asked);
                    ask(
                        "myna-whisper",
                        TakesOver::Unchanged,
                        Box::new(move || asked.borrow_mut().push("removed".into())),
                    );
                }
            });
            row.add_suffix(&remove);
            list.replace_rows(vec![row]);
            Some(list)
        }
        fn hint(&self) -> Option<String> {
            None
        }
    }

    /// The setups list with the hub in place; keep the hub alive.
    pub(crate) fn with_hub() -> (Rc<ProcessingUi>, Rc<Hub>) {
        let (ui, _page) = installed(&Graphs::shipped());
        let hub = Rc::new(Hub {
            asked: Rc::default(),
        });
        let weak = Rc::downgrade(&hub);
        ui.set_model_hub(weak);
        (ui, hub)
    }

    fn widgets(ui: &ProcessingUi) -> Vec<gtk::Widget> {
        let page = ui
            .managing
            .borrow()
            .clone()
            .expect("the Plugins page is open");
        let mut out = Vec::new();
        all(page.content.upcast_ref(), &mut out);
        out
    }

    /// The headings of the page's groups, top to bottom.
    pub(crate) fn headings(ui: &ProcessingUi) -> Vec<String> {
        let page = ui
            .managing
            .borrow()
            .clone()
            .expect("the Plugins page is open");
        let sections = page.sections.borrow();
        sections
            .iter()
            .map(|section| section.group.title().to_string())
            .filter(|title| !title.is_empty())
            .collect()
    }

    fn button_in_row(ui: &ProcessingUi, row: &str, label: &str) -> gtk::Button {
        widgets(ui)
            .into_iter()
            .filter_map(|w| w.downcast::<adw::PreferencesRow>().ok())
            .filter(|r| r.title() == row)
            .flat_map(|r| {
                let mut inside = Vec::new();
                all(r.upcast_ref(), &mut inside);
                inside
            })
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .find(|b| b.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("a {label} button on {row}"))
    }

    #[test]
    fn the_page_lists_speech_models_then_each_kind_of_plugin() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            open(&ui, None);
            assert_eq!(headings(&ui), ["Speech Models", "Text plugins", "Voices"]);
        });
    }

    #[test]
    fn the_memory_footer_follows_connected_and_setup_models() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            open(&ui, None);
            let footer = || {
                widgets(&ui)
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Label>().ok())
                    .find(|l| l.widget_name() == "speech-model-memory")
                    .expect("memory footer")
                    .label()
                    .to_string()
            };
            assert!(footer().contains("No speech model is connected."));
            ui.set_models(vec!["myna-whisper".into()]);
            assert!(
                footer().contains("Whisper"),
                "connection discovery refreshes the footer"
            );
            ui.set_models(Vec::new());
            assert!(footer().contains("No speech model is connected."));
            ui.set_models(vec!["myna-whisper".into()]);
            crate::graphs_ui::change(&ui, "clean-and-tidy", |g| {
                g.model.provider = Some("myna-parakeet".into());
            });
            let line = footer();
            assert!(line.contains("Whisper"), "{line}");
            assert!(line.contains("Parakeet"), "{line}");
            assert!(line.contains("A model loads once"), "{line}");
        });
    }

    /// Every visible button the page draws, by label.
    fn button_labels(ui: &ProcessingUi) -> Vec<String> {
        widgets(ui)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .filter(|button| {
                let mut shown = true;
                let mut widget = Some(button.clone().upcast::<gtk::Widget>());
                while let Some(w) = widget {
                    shown &= w.is_visible();
                    widget = w.parent();
                }
                shown
            })
            .filter_map(|button| {
                let row = button.ancestor(adw::ActionRow::static_type());
                let title = row.and_downcast::<adw::ActionRow>().map(|row| row.title());
                button.label().map(|label| match title {
                    Some(title) if label == "Remove" => format!("{label} on {title}"),
                    _ => label.to_string(),
                })
            })
            .collect()
    }

    #[test]
    fn a_runtime_that_installs_nothing_shows_the_plugins_with_no_install_or_remove() {
        crate::ui::on_gtk_thread(|| {
            let _profile = crate::ui::capabilities::scoped(
                myna_control::runtime::RuntimeCapabilities::READ_ONLY,
            );
            let (ui, _hub) = with_hub();
            voice_snap(&ui, true, true);
            open(&ui, None);

            let labels = button_labels(&ui);
            assert!(
                !labels
                    .iter()
                    // The hub's own list is the catalog's, covered there.
                    .any(|label| ["Install", "Connect"].contains(&label.as_str())
                        || (label.starts_with("Remove") && label != "Remove on Whisper")),
                "{labels:?}"
            );
            assert_eq!(headings(&ui), ["Speech Models", "Text plugins", "Voices"]);
        });
    }

    #[test]
    fn a_runtime_that_installs_offers_install_on_the_plugins_not_installed() {
        crate::ui::on_gtk_thread(|| {
            let _profile =
                crate::ui::capabilities::scoped(myna_control::runtime::RuntimeCapabilities::ALL);
            let (ui, _hub) = with_hub();
            open(&ui, None);

            assert!(button_labels(&ui).contains(&"Install".to_owned()));
        });
    }

    #[test]
    fn a_route_lists_its_category_first() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            open(&ui, Some("Text plugins"));
            assert_eq!(headings(&ui), ["Text plugins", "Speech Models", "Voices"]);
        });
    }

    fn voice_snap(ui: &ProcessingUi, installed: bool, connected: bool) {
        let standing = Standing {
            installed,
            connected,
            network: false,
        };
        ui.standings
            .borrow_mut()
            .insert(voices::SNAP.into(), standing);
    }

    fn asked(ui: &ProcessingUi) -> Option<(String, Action)> {
        ui.requested.borrow_mut().pop()
    }

    #[test]
    fn each_voice_installs_with_the_voice_snap() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            open(&ui, None);
            button_in_row(&ui, "Davefx (Español)", "Install").emit_clicked();
            let wanted = Action::Install(vec!["voice-es-es-davefx".into()]);
            assert_eq!(asked(&ui), Some((voices::SNAP.into(), wanted)));
        });
    }

    #[test]
    fn a_voice_snap_myna_is_not_connected_to_offers_to_connect_it() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            voice_snap(&ui, true, false);
            open(&ui, None);
            button_in_row(&ui, "Piper Voices", "Connect").emit_clicked();
            let wanted = Action::Install(Vec::new());
            assert_eq!(asked(&ui), Some((voices::SNAP.into(), wanted)));
        });
    }

    #[test]
    fn an_installed_voice_is_removed_on_its_own_and_the_snap_whole() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            voice_snap(&ui, true, true);
            *ui.voices.borrow_mut() = crate::voice_row::parse(Some(
                r#"[{"id":"en_US-norman-medium","language":"en-US","name":"Norman"}]"#,
            ));
            open(&ui, None);
            button_in_row(&ui, "Norman (English)", "Remove").emit_clicked();
            let wanted = Action::Remove(Some("voice-en-us-norman".into()));
            assert_eq!(asked(&ui), Some((voices::SNAP.into(), wanted)));
            button_in_row(&ui, "Piper Voices", "Remove").emit_clicked();
            assert_eq!(
                asked(&ui),
                Some((voices::SNAP.into(), Action::Remove(None)))
            );
            button_in_row(&ui, "LJ Speech (English)", "Install").emit_clicked();
            let wanted = Action::Install(vec!["voice-en-us-ljspeech".into()]);
            assert_eq!(asked(&ui), Some((voices::SNAP.into(), wanted)));
        });
    }

    #[test]
    fn every_catalog_plugin_has_an_install_button_until_it_is_installed() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            open(&ui, None);
            for addon in addons::catalog() {
                button_in_row(&ui, &addon.name, "Install").emit_clicked();
            }
            let asked: Vec<_> = ui.requested.borrow().iter().cloned().collect();
            let wanted: Vec<_> = addons::catalog()
                .iter()
                .map(|a| (a.provider.clone(), Action::Install(Vec::new())))
                .collect();
            assert_eq!(asked, wanted);
        });
    }

    #[test]
    fn an_install_pressed_during_another_waits_its_turn_and_says_so() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            open(&ui, None);
            *ui.busy.borrow_mut() = Some("myna-text".into());
            let press = button_in_row(&ui, "Translation", "Install");
            assert!(press.is_sensitive(), "the press is not refused");
            press.emit_clicked();
            assert!(ui.requested.borrow().is_empty(), "not started meanwhile");
            assert!(ui.queued_for("myna-translation"), "the press is kept");
            let mut seen = Vec::new();
            for w in widgets(&ui) {
                if let Ok(label) = w.downcast::<gtk::Label>() {
                    seen.push(label.label().to_string());
                }
            }
            assert!(
                seen.iter().any(|t| t == "Waiting for the other change"),
                "the row says it waits: {seen:?}"
            );
            let next = ui.finished();
            assert_eq!(
                next,
                Some(("myna-translation".to_owned(), Action::Install(Vec::new())))
            );
            assert!(!ui.queued_for("myna-translation"));
        });
    }

    /// Plugins while Writing Tools installs and Translation waits.
    fn waiting_page(running: &str) -> (Rc<ProcessingUi>, adw::PreferencesPage) {
        let (ui, _hub) = with_hub();
        open(&ui, None);
        *ui.busy.borrow_mut() = Some(running.into());
        button_in_row(&ui, "Translation", "Install").emit_clicked();
        let page = ui.managing.borrow().clone().expect("open").content.clone();
        if let Some(toolbar) = page
            .ancestor(adw::ToolbarView::static_type())
            .and_downcast::<adw::ToolbarView>()
        {
            toolbar.set_content(gtk::Widget::NONE);
        }
        (ui, page)
    }

    #[test]
    fn running_and_waiting_rows_fit_a_narrow_window_at_large_text() {
        use crate::processing_ui::tests::NarrowWindow;
        crate::ui::on_gtk_thread(|| {
            let window = NarrowWindow::large_text();
            let (_other, only) = waiting_page("myna-elsewhere");
            let found = window.problems("only waiting", &only, only.upcast_ref());
            assert!(found.is_empty(), "{found:#?}");
            for running in ["myna-text", voices::SNAP] {
                let (_ui, page) = waiting_page(running);
                let found = window.problems("running and waiting", &page, page.upcast_ref());
                assert!(found.is_empty(), "{running}: {found:#?}");
                progress_is_below_text(&page);
                window.shoot_scrolled("plugins waiting scrolled 360 px 200 percent", &page, 330.0);
            }
        });
    }

    /// Assert the visible layout, not just the current font's minimum width.
    fn progress_is_below_text(page: &adw::PreferencesPage) {
        let mut inside = Vec::new();
        all(page.upcast_ref(), &mut inside);
        let meter = inside
            .iter()
            .filter_map(|widget| widget.downcast_ref::<gtk::Label>())
            .find(|label| label.label() == "Installing…")
            .expect("the running install's meter");
        let row = meter
            .ancestor(adw::ActionRow::static_type())
            .and_downcast::<adw::ActionRow>()
            .expect("the running plugin's row");
        let title = inside
            .iter()
            .filter_map(|widget| widget.downcast_ref::<gtk::Label>())
            .find(|label| label.label() == row.title())
            .expect("the running plugin's title");
        let meter_bounds = meter.compute_bounds(&row).expect("placed meter");
        let title_bounds = title.compute_bounds(&row).expect("placed title");
        assert!(
            meter_bounds.y() >= title_bounds.y() + title_bounds.height(),
            "the narrow row must place progress below its text"
        );
    }

    #[test]
    fn a_waiting_note_is_one_line_in_a_wide_row_and_shot_at_900_px() {
        use crate::processing_ui::tests::{all, pump, save_shot, settle_layout, shots_dir};
        crate::ui::on_gtk_thread(|| {
            let window = gtk::Window::builder()
                .default_width(900)
                .default_height(1400)
                .build();
            window.present();
            let (_ui, page) = waiting_page("myna-text");
            window.set_child(Some(&page));
            settle_layout(&window);
            let mut inside = Vec::new();
            all(page.upcast_ref(), &mut inside);
            let note = inside
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Label>())
                .find(|l| l.label() == "Waiting for the other change")
                .expect("the waiting note");
            // The note starts wrapped and a tick callback unwraps it in the
            // frame after the page has its width: wait for that frame, not
            // for a quiet that a loaded machine can sit through first.
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while note.layout().line_count() != 1 && std::time::Instant::now() < end {
                pump(10);
            }
            assert_eq!(
                note.layout().line_count(),
                1,
                "one line while the row is wide"
            );
            if let Some(dir) = shots_dir() {
                save_shot(&window, &dir.join("plugins-waiting-900.png"));
            }
            window.destroy();
        });
    }

    fn text_install_failed() -> Result<(), myna_control::ports::SystemConfiguratorError> {
        Err(
            myna_control::ports::SystemConfiguratorError::request_execution(
                "POST /v2/snaps/myna-text (install components)",
                Some(500),
                "boom",
            ),
        )
    }

    #[test]
    fn a_failed_change_still_runs_the_one_queued_behind_it() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            *ui.busy.borrow_mut() = Some("myna-text".into());
            ui.change_addon("myna-translation", Action::Install(Vec::new()));
            assert!(ui.queued_for("myna-translation"));
            ui.concluded(
                "myna-text",
                "Could not install {addon}",
                text_install_failed(),
            );
            assert!(ui.busy.borrow().is_none(), "the failed change is over");
            assert!(!ui.queued_for("myna-translation"), "the queue is drained");
            assert_eq!(
                *ui.requested.borrow(),
                [("myna-translation".to_owned(), Action::Install(Vec::new()))]
            );
        });
    }

    #[test]
    fn a_cancelled_or_finished_change_runs_the_next_too() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            for outcome in [
                Ok(()),
                Err(myna_control::ports::SystemConfiguratorError::Cancelled),
            ] {
                ui.requested.borrow_mut().clear();
                *ui.busy.borrow_mut() = Some("myna-text".into());
                ui.change_addon("myna-translation", Action::Install(Vec::new()));
                ui.concluded("myna-text", "Could not install {addon}", outcome);
                assert_eq!(ui.requested.borrow().len(), 1);
            }
        });
    }

    #[test]
    fn remove_and_restart_queue_behind_a_running_change_in_order() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            *ui.busy.borrow_mut() = Some("myna-text".into());
            ui.change_addon("myna-translation", Action::Remove(None));
            ui.change_addon("myna-diarization", Action::Restart);
            assert!(ui.requested.borrow().is_empty(), "nothing starts meanwhile");
            assert!(ui.queued_for("myna-translation") && ui.queued_for("myna-diarization"));
            ui.concluded("myna-text", "Could not install {addon}", Ok(()));
            ui.concluded("myna-translation", "Could not remove {addon}", Ok(()));
            assert_eq!(
                *ui.requested.borrow(),
                [
                    ("myna-translation".to_owned(), Action::Remove(None)),
                    ("myna-diarization".to_owned(), Action::Restart),
                ]
            );
        });
    }

    #[test]
    fn a_voice_waits_its_turn_and_the_voices_row_says_so() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            open(&ui, None);
            *ui.busy.borrow_mut() = Some("myna-text".into());
            button_in_row(&ui, "Davefx (Español)", "Install").emit_clicked();
            assert!(ui.requested.borrow().is_empty(), "not started meanwhile");
            assert!(ui.queued_for(voices::SNAP));
            let page = ui.managing.borrow().clone().expect("open");
            assert!(
                crate::processing_ui::tests::waiting_notes(page.content.upcast_ref()) >= 1,
                "the voices row says it waits"
            );
        });
    }

    #[test]
    fn an_installed_plugin_has_a_remove_button_that_removes_it() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            let standing = Standing {
                installed: true,
                connected: true,
                network: false,
            };
            ui.standings
                .borrow_mut()
                .insert("myna-text".into(), standing);
            open(&ui, None);
            button_in_row(&ui, "Writing Tools", "Remove").emit_clicked();
            assert_eq!(
                *ui.requested.borrow(),
                [("myna-text".to_owned(), Action::Remove(None))]
            );
            drop(button_in_row(&ui, "Translation", "Install"));
        });
    }

    /// Writing Tools serves its rules, its one model removed: the step that
    /// needs it stays in the plugin, to install again.
    #[test]
    fn a_removed_model_can_be_installed_again_from_its_plugin() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            let served = vec![myna_graphs::text_wire::Served {
                provider: "myna-text".into(),
                models: Vec::new(),
                tasks: addons::addon("myna-text").unwrap().tasks.clone(),
            }];
            ui.served.borrow_mut().clone_from(&served);
            let standing = Standing {
                installed: true,
                connected: true,
                network: false,
            };
            ui.standings
                .borrow_mut()
                .insert("myna-text".into(), standing);
            open(&ui, None);
            button_in_row(&ui, "Tidy up speech (English)", "Install").emit_clicked();
            assert_eq!(
                *ui.requested.borrow(),
                [(
                    "myna-text".to_owned(),
                    Action::Install(vec!["model-disfluency-en".into()])
                )]
            );
            if let Some(dir) = crate::processing_ui::tests::shots_dir() {
                let page = ui.managing.borrow().clone().expect("open").content.clone();
                page.ancestor(adw::ToolbarView::static_type())
                    .and_downcast::<adw::ToolbarView>()
                    .expect("the page's toolbar view")
                    .set_content(gtk::Widget::NONE);
                let window = gtk::Window::builder()
                    .default_width(700)
                    .default_height(700)
                    .child(&page)
                    .build();
                window.present();
                crate::processing_ui::tests::settle_layout(&window);
                // The page asked a daemon this test does not have.
                *ui.served.borrow_mut() = served;
                refresh(&ui);
                crate::processing_ui::tests::settle_layout(&window);
                crate::processing_ui::tests::save_shot(
                    &window,
                    &dir.join("plugins-model-removed-700.png"),
                );
                window.set_child(gtk::Widget::NONE);
                window.destroy();
            }
        });
    }

    #[test]
    fn a_running_removal_says_removing_and_an_install_installing() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            open(&ui, None);
            let says = |text: &str| {
                widgets(&ui)
                    .iter()
                    .filter_map(|w| w.downcast_ref::<gtk::Label>())
                    .any(|l| l.label() == text)
            };
            ui.begin("myna-text", &Action::Remove(None));
            refresh(&ui);
            assert!(says("Removing…") && !says("Installing…"));
            ui.begin("myna-text", &Action::Install(Vec::new()));
            refresh(&ui);
            assert!(says("Installing…") && !says("Removing…"));
        });
    }

    #[test]
    fn a_downloaded_model_sits_inside_its_plugin() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            let addon = addons::addon("myna-translation").unwrap();
            let listed = addon
                .models
                .iter()
                .find(|m| m.install.is_some())
                .expect("a downloadable model");
            let mut model = myna_graphs::text_wire::Capability {
                id: listed.id.clone(),
                task: "text.translate".into(),
                class: "translate".into(),
                ..Default::default()
            };
            model.covers.insert("language".into(), vec!["en".into()]);
            model.covers.insert("to".into(), vec!["es".into()]);
            *ui.served.borrow_mut() = vec![myna_graphs::text_wire::Served {
                provider: "myna-translation".into(),
                models: vec![model],
                tasks: Vec::new(),
            }];
            let standing = Standing {
                installed: true,
                connected: true,
                network: false,
            };
            ui.standings
                .borrow_mut()
                .insert("myna-translation".into(), standing);
            open(&ui, None);
            let plugin = widgets(&ui)
                .into_iter()
                .filter_map(|w| w.downcast::<adw::ExpanderRow>().ok())
                .find(|r| r.title() == "Translation")
                .expect("the plugin's row holds its models");
            assert!(plugin.is_expanded());
            let mut inside = Vec::new();
            all(plugin.upcast_ref(), &mut inside);
            assert!(
                inside
                    .iter()
                    .filter_map(|w| w.downcast_ref::<adw::ActionRow>())
                    .any(|r| r.subtitle().as_deref() == Some("Downloaded model"))
            );
            button_in_row(&ui, "Translation", "Remove");
        });
    }

    /// The daemon drops off the bus and returns within a second, and what it
    /// serves goes empty and comes back: a press on a row in that second must
    /// land, so the rows and their buttons stay the widgets they were.
    #[test]
    fn a_daemon_that_leaves_and_returns_keeps_the_plugin_buttons() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            let addon = addons::addon("myna-translation").unwrap();
            let listed = addon
                .models
                .iter()
                .find(|m| m.install.is_some())
                .expect("a downloadable model");
            let mut model = myna_graphs::text_wire::Capability {
                id: listed.id.clone(),
                task: "text.translate".into(),
                class: "translate".into(),
                ..Default::default()
            };
            model.covers.insert("language".into(), vec!["en".into()]);
            model.covers.insert("to".into(), vec!["es".into()]);
            let served = vec![myna_graphs::text_wire::Served {
                provider: "myna-translation".into(),
                models: vec![model],
                tasks: Vec::new(),
            }];
            *ui.served.borrow_mut() = served.clone();
            let standing = Standing {
                installed: true,
                connected: true,
                network: false,
            };
            for snap in ["myna-translation", "myna-text"] {
                ui.standings.borrow_mut().insert(snap.into(), standing);
            }
            open(&ui, None);
            let held = button_in_row(&ui, "Translation", "Remove");
            let writing = button_in_row(&ui, "Writing Tools", "Remove");
            let page = ui.managing.borrow().clone().expect("the page is open");

            *ui.served.borrow_mut() = Vec::new();
            refresh(&ui);
            *ui.served.borrow_mut() = served;
            refresh(&ui);

            assert_eq!(
                button_in_row(&ui, "Translation", "Remove"),
                held,
                "the daemon's return replaced the Translation button"
            );
            assert_eq!(button_in_row(&ui, "Writing Tools", "Remove"), writing);
            let inside = |button: &gtk::Button| {
                button
                    .ancestor(adw::PreferencesRow::static_type())
                    .is_some_and(|row| widgets(&ui).contains(&row))
            };
            assert!(inside(&held), "the button left the page");
            let pressed = Rc::new(std::cell::Cell::new(0));
            held.connect_clicked({
                let pressed = Rc::clone(&pressed);
                move |_| pressed.set(pressed.get() + 1)
            });
            held.emit_clicked();
            assert_eq!(pressed.get(), 1, "the held button no longer takes a press");
            assert!(page.sections.borrow().len() >= 3);
        });
    }

    /// What an accessibility press does: activate the button, which clicks
    /// it a quarter of a second later unless it leaves its window first.
    fn press_then(bounce: bool) {
        crate::ui::on_gtk_thread(move || {
            let (ui, _hub) = with_hub();
            let addon = addons::addon("myna-translation").unwrap();
            let listed = addon
                .models
                .iter()
                .find(|m| m.install.is_some())
                .expect("a downloadable model");
            let mut model = myna_graphs::text_wire::Capability {
                id: listed.id.clone(),
                task: "text.translate".into(),
                class: "translate".into(),
                ..Default::default()
            };
            model.covers.insert("language".into(), vec!["en".into()]);
            model.covers.insert("to".into(), vec!["es".into()]);
            let served = vec![myna_graphs::text_wire::Served {
                provider: "myna-translation".into(),
                models: vec![model],
                tasks: Vec::new(),
            }];
            *ui.served.borrow_mut() = served.clone();
            let standing = Standing {
                installed: true,
                connected: true,
                network: false,
            };
            for snap in ["myna-translation", "myna-text"] {
                ui.standings.borrow_mut().insert(snap.into(), standing);
            }
            open(&ui, None);
            let window = gtk::Window::builder().child(&ui.nav()).build();
            window.present();
            crate::processing_ui::tests::pump(300);
            let held = button_in_row(&ui, "Translation", "Remove");
            assert!(held.is_realized(), "the button is on screen");
            let pressed = Rc::new(std::cell::Cell::new(0));
            held.connect_clicked({
                let pressed = Rc::clone(&pressed);
                move |_| pressed.set(pressed.get() + 1)
            });
            held.activate();
            if bounce {
                *ui.served.borrow_mut() = Vec::new();
                refresh(&ui);
                *ui.served.borrow_mut() = served;
                refresh(&ui);
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while pressed.get() == 0 && std::time::Instant::now() < deadline {
                crate::processing_ui::tests::pump(50);
            }
            window.set_child(gtk::Widget::NONE);
            window.destroy();
            assert_eq!(pressed.get(), 1, "the press was lost (bounce: {bounce})");
        });
    }

    #[test]
    fn a_press_without_a_bounce_clicks() {
        press_then(false);
    }

    #[test]
    fn a_press_in_the_daemons_bounce_still_clicks() {
        press_then(true);
    }

    /// The daemon names a removed add-on gone only after it restarts and
    /// scans; what a next removal asks about must not wait for that.
    #[test]
    fn a_removed_add_on_is_gone_from_what_is_served_at_once() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            let provider = |name: &str| myna_graphs::text_wire::Served {
                provider: name.into(),
                models: Vec::new(),
                tasks: Vec::new(),
            };
            *ui.served.borrow_mut() = vec![provider("myna-translation"), provider("myna-text")];
            ui.forget_removed("myna-translation", None);
            let left: Vec<_> = ui
                .served
                .borrow()
                .iter()
                .map(|s| s.provider.clone())
                .collect();
            assert_eq!(left, ["myna-text"]);
        });
    }

    #[test]
    fn the_speech_models_come_from_the_hub_and_remove_through_its_ask() {
        crate::ui::on_gtk_thread(|| {
            let (ui, hub) = with_hub();
            open(&ui, None);
            button_in_row(&ui, "Whisper", "Remove").emit_clicked();
            assert_eq!(*hub.asked.borrow(), ["removed"], "no setup uses it");
        });
    }

    #[test]
    fn removing_a_model_says_what_takes_over_and_which_setups_break() {
        let graph = |name: &str, model: Option<&str>| {
            let mut graph = myna_graphs::graphs::Graph::new(name, name, vec![]);
            graph.model.provider = model.map(str::to_owned);
            graph
        };
        let graphs = [
            graph("As spoken", None),
            graph("Notes", None),
            graph("Calls", Some("myna-whisper")),
        ];
        let note = |graphs, snap, next| removal_note(graphs, snap, &next);
        let whisper = || TakesOver::Model("Whisper".to_owned());
        assert_eq!(
            note(&graphs, "myna-parakeet", whisper()).as_deref(),
            Some("Myna will use Whisper instead, for As spoken, Notes.")
        );
        assert_eq!(
            note(&graphs, "myna-whisper", TakesOver::Model("Parakeet".into())).as_deref(),
            Some(
                "Myna will use Parakeet instead, for As spoken, Notes.\n\nUsed by Calls. It will need a download again."
            )
        );
        assert_eq!(
            note(&graphs[2..], "myna-parakeet", whisper()).as_deref(),
            Some("Myna will use Whisper instead.")
        );
        assert_eq!(
            note(&graphs, "myna-parakeet", TakesOver::Nothing).as_deref(),
            Some(
                "It is the only speech model installed. Myna cannot hear you until you install one."
            )
        );
        assert_eq!(
            note(&graphs, "myna-whisper", TakesOver::Unchanged).as_deref(),
            Some("Used by Calls. It will need a download again.")
        );
        assert_eq!(note(&graphs, "myna-funasr", TakesOver::Unchanged), None);
    }

    #[test]
    fn the_entry_row_opens_the_page() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _hub) = with_hub();
            let row = entry_row(&ui, Some("Text plugins"));
            assert_eq!(row.title(), "Manage Plugins");
            row.emit_by_name::<()>("activated", &[]);
            assert_eq!(headings(&ui)[0], "Text plugins");
        });
    }
}
