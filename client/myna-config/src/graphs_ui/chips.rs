//! Shared accessible chips and popover rows.

use crate::graphs_view;
use crate::processing_ui::{ProcessingUi, name_button};
use gtk4 as gtk;
use libadwaita::prelude::*;
use myna_graphs::graphs::Graph;

/// A decorative arrow between chips, hidden from assistive technology.
pub(super) fn arrow() -> gtk::Label {
    let arrow = gtk::Label::builder()
        .label("→")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .css_classes(["graph-arrow"])
        .build();
    arrow.set_direction(gtk::TextDirection::Ltr);
    arrow
}

pub(crate) fn chip_content(label: &str, icon: Option<&str>) -> gtk::Box {
    chip_content_with(label, icon, true)
}

/// A chip's content; `wrap` lets its words break over lines, as on a
/// card, where the chips share a line. In a row the label keeps its
/// whole width instead and the row's own title gives way.
pub(crate) fn chip_content_with(label: &str, icon: Option<&str>, wrap: bool) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if let Some(icon) = icon {
        let image = gtk::Image::from_icon_name(icon);
        image.set_accessible_role(gtk::AccessibleRole::Presentation);
        content.append(&image);
    }
    content.append(
        &gtk::Label::builder()
            .label(label)
            .wrap(wrap)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .build(),
    );
    content
}

pub(super) fn chip(label: &str, icon: Option<&str>, class: &str) -> gtk::Button {
    gtk::Button::builder()
        .child(&chip_content(label, icon))
        .css_classes(["chip", class])
        .build()
}

pub(crate) fn name_menu(button: &gtk::MenuButton, name: &str) {
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    if let Some(inner) = button.first_child() {
        inner.update_property(&[gtk::accessible::Property::Label(name)]);
    }
}

/// Change graph `id` as `change` does and store it, if it is still there.
pub(crate) fn change(ui: &ProcessingUi, id: &str, change: impl FnOnce(&mut Graph)) {
    let mut processing = ui.processing();
    if let Some(graph) = processing.graph_mut(id) {
        change(graph);
        ui.write(&processing);
    }
}

pub(crate) fn popover_list() -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    list.set_margin_start(6);
    list.set_margin_end(6);
    list
}

/// A flat menu item in a chip's popover, ticked when it is the current one.
pub(crate) fn menu_item(label: &str, icon: &str, current: bool) -> gtk::Button {
    menu_item_noted(label, None, icon, current)
}

/// A menu item with a dimmed line under its label, read with it.
pub(crate) fn menu_item_noted(
    label: &str,
    note: Option<&str>,
    icon: &str,
    current: bool,
) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let image = gtk::Image::from_icon_name(icon);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    content.append(&image);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_hexpand(true);
    // A note keeps a width in characters, which large text turns into more
    // than a narrow window has.
    let large = gtk::Settings::default().is_some_and(|s| graphs_view::large_text(s.gtk_xft_dpi()));
    let note_width = if large { 12 } else { 30 };
    text.append(
        &gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(note_width)
            .build(),
    );
    if let Some(note) = note {
        text.append(
            &gtk::Label::builder()
                .label(note)
                .xalign(0.0)
                .wrap(true)
                .max_width_chars(note_width)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }
    content.append(&text);
    let tick = gtk::Image::from_icon_name("object-select-symbolic");
    tick.set_accessible_role(gtk::AccessibleRole::Presentation);
    tick.set_opacity(if current { 1.0 } else { 0.0 });
    content.append(&tick);
    let button = gtk::Button::builder()
        .child(&content)
        .css_classes(["flat"])
        .build();
    let said = note.map_or_else(|| label.to_owned(), |note| format!("{label}, {note}"));
    let named = if current {
        // TRANSLATORS: a menu item read aloud when it is the one in use.
        gettextrs::gettext("{item}, in use").replace("{item}", &said)
    } else {
        said
    };
    name_button(&button, &named);
    button
}

/// Text in a popover: dimmed, wrapping.
pub(crate) fn popover_note(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(34)
        .css_classes(["dim-label", "caption"])
        .build()
}
