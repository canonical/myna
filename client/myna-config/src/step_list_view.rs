//! The `list` editor view: one row per step, with its target, switch and
//! buttons. What it shows and what its controls change is `graph_edit`'s.

use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::graph_edit::{Edit, Install, ShownStep};
use crate::graph_editor_ui::edit;
use crate::processing_ui::ProcessingUi;

/// A row for each of graph `id`'s `steps`.
pub fn rows(ui: &Rc<ProcessingUi>, id: &str, steps: Vec<ShownStep>) -> Vec<adw::PreferencesRow> {
    let rows = steps.into_iter().enumerate();
    rows.map(|(index, step)| step_row(ui, id, index, step))
        .collect()
}

/// A step's row: a combo of its targets when it has one, else a plain row.
fn step_row(ui: &Rc<ProcessingUi>, id: &str, index: usize, step: ShownStep) -> adw::PreferencesRow {
    // Makes the edit a control asks for.
    let send = || {
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |change| edit(&ui, &id, change)
    };
    let shown_on = step.shown_on();
    let row: adw::ActionRow = match step.targets {
        Some(targets) => {
            let names = targets.names();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let combo = adw::ComboRow::builder()
                .title(&step.title)
                .subtitle(&step.status)
                .model(&gtk::StringList::new(&names))
                .enable_search(true)
                .expression(gtk::PropertyExpression::new(
                    gtk::StringObject::static_type(),
                    None::<gtk::Expression>,
                    "string",
                ))
                .build();
            combo.set_selected(u32::try_from(targets.selected).unwrap_or_default());
            combo.set_widget_name(&format!("step-{index}-to"));
            let send = send();
            combo.connect_selected_notify(move |combo| {
                if let Some(to) = targets.tags.get(combo.selected() as usize).cloned() {
                    send(Edit::Target { step: index, to });
                }
            });
            combo.upcast()
        }
        None => adw::ActionRow::builder()
            .title(&step.title)
            .subtitle(&step.status)
            .build(),
    };
    row.set_use_markup(false);
    if let Some(install) = step.install {
        install_button(ui, &row, &step.title, None, install);
    }

    let switch = gtk::Switch::builder()
        .active(shown_on)
        .sensitive(!step.cannot_run)
        .valign(gtk::Align::Center)
        .tooltip_text(gettextrs::gettext("Use This Step"))
        .name(format!("step-{index}-on"))
        .build();
    switch.connect_active_notify({
        let send = send();
        move |switch| {
            send(Edit::Switch {
                step: index,
                on: switch.is_active(),
            })
        }
    });
    if step.cannot_run {
        dim_text(row.upcast_ref());
        crate::processing_ui::describe(switch.upcast_ref(), &step.status);
    }
    if let Some(request) = &step.request {
        row.add_suffix(&ask_button(&format!("step-{index}-ask"), request));
    }
    row.add_suffix(&switch);
    if step.has_settings {
        let settings = gtk::Button::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text(gettextrs::gettext("Settings"))
            .valign(gtk::Align::Center)
            .name(format!("step-{index}-settings"))
            .build();
        settings.add_css_class("flat");
        // TRANSLATORS: a button's name; {step} is a processing step such as "Tidy up speech".
        let name = gettextrs::gettext("Settings for {step}").replace("{step}", &step.title);
        crate::processing_ui::name_button(&settings, &name);
        settings.connect_clicked({
            let (ui, id) = (Rc::downgrade(ui), id.to_owned());
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    crate::step_options_ui::open(&ui, &id, index);
                }
            }
        });
        row.add_suffix(&settings);
    }
    let button = |icon: &str, tooltip: String, name: &str, sensitive: bool, change: Edit| {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(&tooltip)
            .valign(gtk::Align::Center)
            .sensitive(sensitive)
            .name(format!("step-{index}-{name}"))
            .build();
        button.add_css_class("flat");
        button.update_property(&[gtk::accessible::Property::Label(&tooltip)]);
        let send = send();
        button.connect_clicked(move |_| send(change.clone()));
        row.add_suffix(&button);
    };
    button(
        "go-up-symbolic",
        gettextrs::gettext("Move Up"),
        "up",
        step.can_move_up,
        Edit::Move {
            from: index,
            to: index.saturating_sub(1),
        },
    );
    button(
        "go-down-symbolic",
        gettextrs::gettext("Move Down"),
        "down",
        step.can_move_down,
        Edit::Move {
            from: index,
            to: index + 1,
        },
    );
    button(
        "user-trash-symbolic",
        gettextrs::gettext("Remove"),
        "remove",
        true,
        Edit::Remove(index),
    );
    row.upcast()
}

/// Fade a row's title and subtitle, which its controls do not share: its
/// buttons stay as readable as any.
fn dim_text(widget: &gtk::Widget) {
    if widget.downcast_ref::<gtk::Label>().is_some()
        && (widget.has_css_class("title") || widget.has_css_class("subtitle"))
    {
        widget.set_opacity(0.55);
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        dim_text(&next);
        child = next.next_sibling();
    }
}

/// The button that opens the web page asking a plugin for a language.
pub(crate) fn ask_button(name: &str, request: &crate::addons::LanguageRequest) -> gtk::Button {
    let named = crate::graphs_view::ask_for_named(&request.step, &request.language);
    // Large text leaves a row no room beside its title for a label.
    let large =
        gtk::Settings::default().is_some_and(|s| crate::graphs_view::large_text(s.gtk_xft_dpi()));
    let button = gtk::Button::builder()
        .tooltip_text(&named)
        .valign(gtk::Align::Center)
        .name(name)
        .build();
    if large {
        button.set_icon_name("web-browser-symbolic");
        button.add_css_class("flat");
    } else {
        button.set_label(&crate::graphs_view::ask_for(&request.language));
    }
    crate::processing_ui::name_button(&button, &named);
    let url = request.url.clone();
    button.connect_clicked(move |button| crate::processing_ui::open_web(button.upcast_ref(), &url));
    button
}

/// The button that installs what a step needs, or a spinner while its
/// add-on's install runs.
pub(crate) fn install_button(
    ui: &Rc<ProcessingUi>,
    row: &adw::ActionRow,
    step: &str,
    setup: Option<&str>,
    install: Install,
) {
    if ui.busy_with(&install.snap) {
        row.add_suffix(&ui.meter());
        return;
    }
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .sensitive(!ui.busy())
        .build();
    // TRANSLATORS: {step} is a processing step, such as "Translate".
    let name = match setup {
        // TRANSLATORS: {step} is a processing step such as "Translate", {setup}
        // the setup it is listed under. A button's name for screen readers.
        Some(setup) => gettextrs::gettext("Install {step} for {setup}")
            .replace("{step}", step)
            .replace("{setup}", setup),
        None => gettextrs::gettext("Install {step}").replace("{step}", step),
    };
    crate::processing_ui::name_button(&button, &name);
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.run_install(install.clone());
            }
        }
    });
    row.add_suffix(&button);
}
