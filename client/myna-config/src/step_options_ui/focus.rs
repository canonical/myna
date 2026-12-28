//! Preserve focus, selection and scroll position across option redraws.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_control::step_options::{Change, TableEdit};

/// The name the focused widget `name` has once `change` is made: a table's
/// widgets are named after their row, which a new phrase renames.
pub(super) fn renamed(name: String, change: &Change) -> String {
    let Change::Table {
        key,
        edit: TableEdit::Set { was, key: now, .. },
    } = change
    else {
        return name;
    };
    let prefix = |row: &str| format!("opt-{key}-{}-", row.replace(' ', "_"));
    match name.strip_prefix(&prefix(was)) {
        Some(cell) => format!("{}{cell}", prefix(now.trim())),
        None => name,
    }
}

/// Focus `widget` again after a redraw. A text field keeps its caret and
/// selection: focusing it anew would select all, and the next key would
/// replace what is there.
pub(super) fn focus_again(widget: &gtk::Widget, selection: Option<(i32, i32)>) {
    let field =
        widget.is::<gtk::Entry>() || widget.is::<adw::EntryRow>() || widget.is::<adw::SpinRow>();
    match (field.then(|| first_text(widget)).flatten(), selection) {
        (Some(text), Some((start, end))) => {
            text.grab_focus_without_selecting();
            text.select_region(start, end);
        }
        _ => {
            grab(widget);
        }
    }
}

/// Focus `widget`, or what is inside it: a cell is a stack, which can
/// refuse the focus its visible button takes.
pub(super) fn grab(widget: &gtk::Widget) -> bool {
    if widget.grab_focus() {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(at) = child {
        if at.is_child_visible() && grab(&at) {
            return true;
        }
        child = at.next_sibling();
    }
    false
}

pub(super) fn first_text(widget: &gtk::Widget) -> Option<gtk::Text> {
    if let Some(text) = widget.downcast_ref::<gtk::Text>() {
        return Some(text.clone());
    }
    let mut child = widget.first_child();
    while let Some(at) = child {
        if let Some(text) = first_text(&at) {
            return Some(text);
        }
        child = at.next_sibling();
    }
    None
}

/// The scroller a preferences page keeps its groups in.
pub(super) fn scrolled(widget: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    if let Some(scrolled) = widget.downcast_ref::<gtk::ScrolledWindow>() {
        return Some(scrolled.clone());
    }
    let mut child = widget.first_child();
    while let Some(at) = child {
        if let Some(found) = scrolled(&at) {
            return Some(found);
        }
        child = at.next_sibling();
    }
    None
}

/// Scroll `scroll` back to `at` once its rows have the height to reach it.
/// A value set before the layout that follows a redraw is clamped to the
/// old, shorter page, which dropped the user to the top.
pub(super) fn scroll_back(scroll: &gtk::Adjustment, at: f64) {
    let reached = move |scroll: &gtk::Adjustment| scroll.upper() - scroll.page_size() >= at;
    glib::g_debug!(
        "myna-config",
        "scroll back to {at}: upper {}, page {}",
        scroll.upper(),
        scroll.page_size()
    );
    if reached(scroll) {
        scroll.set_value(at);
        return;
    }
    let waiting = Rc::new(RefCell::new(None::<glib::SignalHandlerId>));
    let id = scroll.connect_changed({
        let waiting = Rc::clone(&waiting);
        move |scroll| {
            if reached(scroll) {
                glib::g_debug!(
                    "myna-config",
                    "scroll back to {at}, page grown: upper {}, page {}",
                    scroll.upper(),
                    scroll.page_size()
                );
                scroll.set_value(at);
                if let Some(id) = waiting.take() {
                    scroll.disconnect(id);
                }
            }
        }
    });
    *waiting.borrow_mut() = Some(id);
    // The page may never grow that far, and the wait must not outlive the
    // redraw it belongs to.
    glib::timeout_add_local_once(std::time::Duration::from_secs(1), {
        let scroll = scroll.clone();
        move || {
            if let Some(id) = waiting.take() {
                scroll.disconnect(id);
            }
        }
    });
}
