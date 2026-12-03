//! Past Dictations, a page of its own reached from the last row of the
//! Dictation tab, apart from the settings: the switch that keeps a record,
//! how long, then what was recorded, newest first, each dictation to copy and,
//! opened, what was heard and what each step did. The record is the daemon's
//! (`myna_core::history`), followed as it grows.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::history::{self, Entry, Outcome};

use crate::processing_ui::ProcessingUi;

/// How many dictations show at first, and how many each Show More adds.
const FIRST: usize = 20;
const MORE: usize = 20;

struct Group {
    group: adw::PreferencesGroup,
    clear: gtk::Button,
    rows: RefCell<Vec<gtk::Widget>>,
    shown: Cell<usize>,
    path: Option<std::path::PathBuf>,
    /// Kept so the record stays followed while the group lives.
    monitor: Option<gio::FileMonitor>,
}

/// Add the row that opens Past Dictations to the end of `settings`.
pub fn install(ui: &Rc<ProcessingUi>, settings: &adw::PreferencesPage) {
    let page = adw::PreferencesPage::new();
    let pushed = crate::processing_ui::subpage(&gettextrs::gettext("Past Dictations"), &page);
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Past Dictations"))
        .activatable(true)
        .build();
    let arrow = gtk::Image::from_icon_name("go-next-symbolic");
    arrow.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.add_suffix(&arrow);
    row.connect_activated({
        let (ui, pushed) = (Rc::downgrade(ui), pushed.clone());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.nav.push(&pushed);
            }
        }
    });
    let says = {
        let (row, settings) = (row.downgrade(), ui.settings.clone());
        move || {
            let Some(row) = row.upgrade() else { return };
            let said = if settings.boolean(history::KEY_PROCESSING_HISTORY) {
                gettextrs::gettext("Kept on this computer")
            } else {
                gettextrs::gettext("Not kept")
            };
            row.set_subtitle(&said);
            crate::processing_ui::describe(row.upcast_ref(), &said);
        }
    };
    says();
    ui.settings
        .connect_changed(Some(history::KEY_PROCESSING_HISTORY), move |_, _| says());
    let link = adw::PreferencesGroup::new();
    link.add(&row);
    settings.add(&link);
    fill(ui, &page);
}

/// The record's switch, how long it keeps, and the dictations, on `page`.
fn fill(ui: &Rc<ProcessingUi>, page: &adw::PreferencesPage) {
    let clear = gtk::Button::builder()
        .label(gettextrs::gettext("Clear"))
        .valign(gtk::Align::Center)
        .build();
    clear.add_css_class("flat");
    clear.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "Clear Past Dictations",
    ))]);
    let group = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Record"))
        .header_suffix(&clear)
        .build();
    let keep = adw::SwitchRow::builder()
        .title(gettextrs::gettext("Keep a Record"))
        .subtitle(gettextrs::gettext(
            "Saves what you dictate on this computer only",
        ))
        .build();
    ui.settings
        .bind(history::KEY_PROCESSING_HISTORY, &keep, "active")
        .build();
    group.add(&keep);
    group.add(&keep_for(&ui.settings));
    page.add(&group);

    let path = history::path();
    let monitor = path.as_ref().and_then(|path| {
        gio::File::for_path(path)
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok()
    });
    let this = Rc::new(Group {
        group: group.clone(),
        clear: clear.clone(),
        rows: RefCell::default(),
        shown: Cell::new(FIRST),
        path,
        monitor,
    });
    if let Some(monitor) = &this.monitor {
        let (this, ui) = (Rc::downgrade(&this), Rc::downgrade(ui));
        monitor.connect_changed(move |_, _, _, _| refresh(&this, &ui));
    }
    ui.settings
        .connect_changed(Some(history::KEY_PROCESSING_HISTORY), {
            let (this, ui) = (Rc::downgrade(&this), Rc::downgrade(ui));
            move |_, _| refresh(&this, &ui)
        });
    clear.connect_clicked({
        let (this, ui) = (Rc::downgrade(&this), Rc::downgrade(ui));
        move |_| {
            if let Some(Some(Err(e))) = this
                .upgrade()
                .map(|t| t.path.as_deref().map(history::clear))
            {
                glib::g_warning!(crate::LOG_DOMAIN, "record not cleared: {e}");
            }
            refresh(&this, &ui);
        }
    });
    show(&this, ui);
    // The group, and with it the monitor, lives as long as its widget.
    group.connect_destroy(move |_| {
        let _ = &this;
    });
}

fn refresh(group: &Weak<Group>, ui: &Weak<ProcessingUi>) {
    if let (Some(group), Some(ui)) = (group.upgrade(), ui.upgrade()) {
        show(&group, &ui);
    }
}

fn show(this: &Rc<Group>, ui: &Rc<ProcessingUi>) {
    for row in this.rows.borrow_mut().drain(..) {
        this.group.remove(&row);
    }
    let entries = this.path.as_deref().map(history::read).unwrap_or_default();
    this.clear.set_visible(!entries.is_empty());
    let mut rows: Vec<gtk::Widget> = Vec::new();
    if entries.is_empty() {
        if ui.settings.boolean(history::KEY_PROCESSING_HISTORY) {
            let none = adw::ActionRow::builder()
                .title(gettextrs::gettext("Nothing recorded yet"))
                .build();
            rows.push(none.upcast());
        }
    } else {
        let world = ui.world();
        let shown = entries.iter().take(this.shown.get());
        rows.extend(shown.map(|entry| entry_row(ui, entry, &world).upcast()));
    }
    if entries.len() > this.shown.get() {
        let more = adw::ActionRow::builder()
            .title(gettextrs::gettext("Show More"))
            .activatable(true)
            .build();
        more.add_suffix(&gtk::Image::from_icon_name("pan-down-symbolic"));
        more.connect_activated({
            let (this, ui) = (Rc::downgrade(this), Rc::downgrade(ui));
            move |_| {
                if let Some(this) = this.upgrade() {
                    this.shown.set(this.shown.get() + MORE);
                }
                refresh(&this, &ui);
            }
        });
        rows.push(more.upcast());
    }
    for row in &rows {
        this.group.add(row);
    }
    *this.rows.borrow_mut() = rows;
}

/// A button that puts `text` on the clipboard, named `name`.
fn copy_button(ui: &Rc<ProcessingUi>, text: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text(name)
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("flat");
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button.connect_clicked({
        let (ui, text) = (Rc::downgrade(ui), text.to_owned());
        move |button| {
            button.clipboard().set_text(&text);
            if let Some(ui) = ui.upgrade() {
                ui.overlay
                    .add_toast(adw::Toast::new(&gettextrs::gettext("Copied")));
            }
        }
    });
    button
}

fn entry_row(
    ui: &Rc<ProcessingUi>,
    entry: &Entry,
    world: &crate::step_view::World,
) -> adw::ExpanderRow {
    let when = i64::try_from(entry.time)
        .ok()
        .and_then(|time| glib::DateTime::from_unix_local(time).ok())
        .and_then(|time| time.format("%x %R").ok())
        .map(|time| time.to_string())
        .unwrap_or_default();
    let mut about = vec![when];
    if !entry.graph.1.is_empty() {
        about.push(entry.graph.1.clone());
    }
    match entry.outcome {
        Outcome::Typed => {}
        Outcome::FocusLost => about.push(gettextrs::gettext("Not all typed: the field lost focus")),
        Outcome::Cancelled => about.push(gettextrs::gettext("Cancelled")),
    }
    // A cancelled dictation may have typed nothing: show what was heard.
    let text = if entry.typed.is_empty() {
        &entry.heard
    } else {
        &entry.typed
    };
    let row = adw::ExpanderRow::builder()
        .title(text)
        .subtitle(about.join(" · "))
        .title_lines(2)
        .use_markup(false)
        .build();
    // The button's name says which dictation it copies: every row has one.
    let said: String = text.chars().take(40).collect();
    // TRANSLATORS: {text} is the start of a past dictation.
    let copy = gettextrs::gettext("Copy: {text}").replace("{text}", &said);
    row.add_suffix(&copy_button(ui, text, &copy));
    let line = |title: String, subtitle: &str, copy: Option<String>| {
        let line = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .subtitle_lines(0)
            .use_markup(false)
            .subtitle_selectable(true)
            .build();
        if let Some(name) = copy {
            line.add_suffix(&copy_button(ui, subtitle, &name));
        }
        row.add_row(&line);
    };
    line(
        gettextrs::gettext("Text"),
        text,
        Some(gettextrs::gettext("Copy Text")),
    );
    if !entry.heard.is_empty() && &entry.heard != text {
        line(
            gettextrs::gettext("Heard"),
            &entry.heard,
            Some(gettextrs::gettext("Copy What Was Heard")),
        );
    }
    for step in &entry.steps {
        // TRANSLATORS: {model} answered a processing step in {ms} milliseconds.
        let done = gettextrs::gettext("{model}, {ms} ms");
        let mut what = done
            .replace("{model}", &step.model)
            .replace("{ms}", &step.ms.to_string());
        if step.skipped.is_some() {
            what = format!("{what} · {}", gettextrs::gettext("not used"));
        }
        line(world.label(&step.task), &what, None);
    }
    row
}

/// How long the record keeps a dictation: a count and a unit, applied as
/// they change, and only while the record is kept.
fn keep_for(settings: &gio::Settings) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Keep For"))
        .build();
    let count = gtk::SpinButton::with_range(1.0, 1000.0, 1.0);
    count.set_valign(gtk::Align::Center);
    count.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "How many",
    ))]);
    settings.bind(history::KEY_KEEP, &count, "value").build();
    let names = [
        gettextrs::gettext("Minutes"),
        gettextrs::gettext("Days"),
        gettextrs::gettext("Weeks"),
        gettextrs::gettext("Months"),
        gettextrs::gettext("Years"),
    ];
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let unit = gtk::DropDown::from_strings(&names);
    unit.set_valign(gtk::Align::Center);
    unit.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "Unit",
    ))]);
    let stored = settings.string(history::KEY_KEEP_UNIT);
    let at = history::UNITS
        .iter()
        .position(|u| *u == stored.as_str())
        .unwrap_or(1);
    unit.set_selected(u32::try_from(at).unwrap_or(1));
    unit.connect_selected_notify({
        let settings = settings.clone();
        move |unit| {
            if let Some(name) = history::UNITS.get(unit.selected() as usize) {
                let _ = settings.set_string(history::KEY_KEEP_UNIT, name);
            }
        }
    });
    row.add_suffix(&count);
    row.add_suffix(&unit);
    settings
        .bind(history::KEY_PROCESSING_HISTORY, &row, "sensitive")
        .get_only()
        .build();
    row
}
