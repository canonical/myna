//! Past dictations, a page of the Processing tab: the switch that keeps a
//! record, then what was recorded, newest first, each dictation as typed
//! with what was heard and what each step did underneath. The record is
//! the daemon's (`myna_core::history`), followed as it grows.

use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::history::{self, Entry, Outcome};

use crate::processing_ui::ProcessingUi;

struct Page {
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::PreferencesRow>>,
    path: Option<std::path::PathBuf>,
    /// Kept so the record stays followed while the page lives.
    _monitor: Option<gio::FileMonitor>,
}

/// The row on the Processing tab that opens the page.
pub fn link(ui: &Rc<ProcessingUi>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Past Dictations"))
        .subtitle(gettextrs::gettext("What you said and what was typed"))
        .activatable(true)
        .build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row.connect_activated({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.nav.push(&page(&ui));
            }
        }
    });
    row
}

fn page(ui: &Rc<ProcessingUi>) -> adw::NavigationPage {
    let keep = adw::SwitchRow::builder()
        .title(gettextrs::gettext("Keep a Record"))
        .subtitle(gettextrs::gettext(
            "Saves each processed dictation on this computer only",
        ))
        .build();
    ui.settings
        .bind(history::KEY_PROCESSING_HISTORY, &keep, "active")
        .build();
    let keeping = adw::PreferencesGroup::new();
    keeping.add(&keep);

    let clear = gtk::Button::builder()
        .label(gettextrs::gettext("Clear"))
        .valign(gtk::Align::Center)
        .build();
    clear.add_css_class("flat");
    let group = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Dictations"))
        .header_suffix(&clear)
        .build();

    let path = history::path();
    let monitor = path.as_ref().and_then(|path| {
        gio::File::for_path(path)
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok()
    });
    let page = Rc::new(Page {
        group: group.clone(),
        rows: RefCell::default(),
        path,
        _monitor: monitor.clone(),
    });
    if let Some(monitor) = &monitor {
        let (page, ui) = (Rc::downgrade(&page), Rc::downgrade(ui));
        monitor.connect_changed(move |_, _, _, _| {
            if let (Some(page), Some(ui)) = (page.upgrade(), ui.upgrade()) {
                show(&page, &ui);
            }
        });
    }
    clear.connect_clicked({
        let page = page.clone();
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(Err(e)) = page.path.as_deref().map(history::clear) {
                glib::g_warning!(crate::LOG_DOMAIN, "record not cleared: {e}");
            }
            if let Some(ui) = ui.upgrade() {
                show(&page, &ui);
            }
        }
    });
    show(&page, ui);

    let content = adw::PreferencesPage::new();
    content.add(&keeping);
    content.add(&group);
    // The window's header holds the tab switcher; this one the way back.
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    let navigation = adw::NavigationPage::builder()
        .title(gettextrs::gettext("Past Dictations"))
        .child(&toolbar)
        .build();
    // The page, and with it the monitor, lives as long as its widget.
    navigation.connect_destroy(move |_| {
        let _ = &page;
    });
    navigation
}

fn show(page: &Page, ui: &ProcessingUi) {
    for row in page.rows.borrow_mut().drain(..) {
        page.group.remove(&row);
    }
    let entries = page.path.as_deref().map(history::read).unwrap_or_default();
    if entries.is_empty() {
        let none = adw::ActionRow::builder()
            .title(gettextrs::gettext("Nothing recorded yet"))
            .build();
        page.group.add(&none);
        page.rows.borrow_mut().push(none.upcast());
        return;
    }
    let world = ui.world();
    for entry in entries {
        let row = entry_row(&entry, &world);
        page.group.add(&row);
        page.rows.borrow_mut().push(row.upcast());
    }
}

fn entry_row(entry: &Entry, world: &crate::chain_view::World) -> adw::ExpanderRow {
    let when = i64::try_from(entry.time)
        .ok()
        .and_then(|time| glib::DateTime::from_unix_local(time).ok())
        .and_then(|time| time.format("%x %R").ok())
        .map(|time| time.to_string())
        .unwrap_or_default();
    let mut subtitle = format!("{when} · {}", entry.chain.1);
    match entry.outcome {
        Outcome::Typed => {}
        Outcome::FocusLost => {
            subtitle = format!(
                "{subtitle} · {}",
                gettextrs::gettext("Not all typed: the field lost focus")
            );
        }
        Outcome::Cancelled => {
            subtitle = format!("{subtitle} · {}", gettextrs::gettext("Cancelled"));
        }
    }
    let row = adw::ExpanderRow::builder()
        .title(&entry.typed)
        .subtitle(&subtitle)
        .use_markup(false)
        .build();
    let line = |title: String, subtitle: String| {
        let line = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .use_markup(false)
            .subtitle_selectable(true)
            .build();
        row.add_row(&line);
    };
    line(gettextrs::gettext("Heard"), entry.heard.clone());
    for step in &entry.steps {
        // TRANSLATORS: {model} answered a processing step in {ms} milliseconds.
        let done = gettextrs::gettext("{model}, {ms} ms");
        let mut what = done
            .replace("{model}", &step.model)
            .replace("{ms}", &step.ms.to_string());
        if step.skipped.is_some() {
            what = format!("{what} · {}", gettextrs::gettext("not used"));
        }
        line(world.label(&step.task), what);
    }
    row
}
