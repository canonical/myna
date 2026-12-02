//! The `sentences` editor view: the chain read as one sentence, "First, A
//! then B then C. Then type it.", each step a chip whose popover holds its
//! controls. What it shows and what its controls change is `chain_edit`'s.

use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::chain_edit::{Edit, ShownStep};
use crate::chain_editor_ui::edit;
use crate::chain_view::State;
use crate::processing_ui::ProcessingUi;

thread_local! {
    /// The step whose popover the next drawing opens again, so a change
    /// made in it does not close it.
    static REOPEN: Cell<Option<usize>> = const { Cell::new(None) };
}

/// One row holding chain `id`'s `steps` as a sentence.
pub fn rows(ui: &Rc<ProcessingUi>, id: &str, steps: Vec<ShownStep>) -> Vec<adw::PreferencesRow> {
    let words = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .halign(gtk::Align::Start)
        .css_classes(["step-sentence"])
        .max_children_per_line(64)
        .column_spacing(6)
        .row_spacing(6)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    let word = |text: String| {
        let label = gtk::Label::new(Some(&text));
        label.add_css_class("dim-label");
        words.append(&label);
    };
    let reopen = REOPEN.take();
    if steps.is_empty() {
        word(gettextrs::gettext("Type what you said."));
    }
    let count = steps.len();
    for (index, step) in steps.into_iter().enumerate() {
        word(if index == 0 {
            gettextrs::gettext("First,")
        } else {
            gettextrs::gettext("then")
        });
        let chip = chip(ui, id, index, step);
        words.append(&chip);
        if reopen == Some(index) {
            glib::idle_add_local_once(move || chip.popup());
        }
    }
    if count > 0 {
        word(gettextrs::gettext("then type it."));
    }
    // FlowBox children take focus themselves; only the chips should.
    let mut child = words.first_child();
    while let Some(widget) = child {
        widget.set_focusable(false);
        child = widget.next_sibling();
    }
    let row = adw::PreferencesRow::builder()
        .activatable(false)
        .child(&words)
        .build();
    vec![row]
}

/// What a chip says: the step, and the language it makes.
fn chip_text(step: &ShownStep) -> String {
    match &step.targets {
        Some(targets) => {
            let to = targets
                .names()
                .get(targets.selected)
                .cloned()
                .unwrap_or_default();
            // TRANSLATORS: {step} is a processing step, such as "Translate";
            // {language} is what it makes, such as "Español".
            let frame = gettextrs::gettext("{step} to {language}");
            frame
                .replace("{step}", &step.title)
                .replace("{language}", &to)
        }
        None => step.title.clone(),
    }
}

/// A step as a chip: its state as an icon and style, its controls in a
/// popover.
fn chip(ui: &Rc<ProcessingUi>, id: &str, index: usize, step: ShownStep) -> gtk::MenuButton {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let icon = match step.state {
        State::Needs(_) => Some("folder-download-symbolic"),
        State::Unknown | State::Unavailable => Some("dialog-warning-symbolic"),
        State::Off | State::Ready | State::Already => None,
    };
    if let Some(icon) = icon {
        content.append(&gtk::Image::from_icon_name(icon));
    }
    content.append(&gtk::Label::new(Some(&chip_text(&step))));
    let chip = gtk::MenuButton::builder()
        .child(&content)
        .always_show_arrow(false)
        .tooltip_text(&step.status)
        .name(format!("step-{index}-chip"))
        .build();
    chip.add_css_class("step-chip");
    match step.state {
        State::Off | State::Already => chip.add_css_class("idle"),
        State::Needs(_) | State::Unknown | State::Unavailable => chip.add_css_class("stuck"),
        State::Ready => {}
    }
    chip.update_property(&[
        gtk::accessible::Property::Label(&chip_text(&step)),
        gtk::accessible::Property::Description(&step.status),
    ]);
    chip.set_popover(Some(&controls(ui, id, index, step)));
    chip
}

/// The popover of a step's chip: what it does, and every change it takes.
fn controls(ui: &Rc<ProcessingUi>, id: &str, index: usize, step: ShownStep) -> gtk::Popover {
    // Makes the edit a control asks for, opening the popover of the step
    // `then` names again.
    let send = |then: Option<usize>| {
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |change| {
            REOPEN.set(then);
            edit(&ui, &id, change);
        }
    };
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .width_request(260)
        .build();
    let title = gtk::Label::builder().label(&step.title).xalign(0.0).build();
    title.add_css_class("heading");
    column.append(&title);
    let status = gtk::Label::builder()
        .label(&step.status)
        .xalign(0.0)
        .wrap(true)
        .build();
    status.add_css_class("dim-label");
    column.append(&status);
    if let Some(example) = &step.example {
        let line = gtk::Label::builder()
            .label(crate::add_step_ui::example_line(example))
            .xalign(0.0)
            .wrap(true)
            .build();
        line.add_css_class("caption");
        column.append(&line);
    }
    if let Some(install) = step.install {
        let control = crate::chain_list_view::install_control(ui, &step.title, install);
        control.set_halign(gtk::Align::Start);
        column.append(&control);
    }
    if let Some(targets) = step.targets {
        let names = targets.names();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let to = gtk::DropDown::from_strings(&names);
        to.set_selected(u32::try_from(targets.selected).unwrap_or_default());
        to.set_enable_search(true);
        to.set_expression(Some(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            None::<gtk::Expression>,
            "string",
        )));
        to.set_widget_name(&format!("step-{index}-to"));
        to.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
            "Language",
        ))]);
        let send = send(Some(index));
        to.connect_selected_notify(move |to| {
            if let Some(tag) = targets.tags.get(to.selected() as usize).cloned() {
                send(Edit::Target {
                    step: index,
                    to: tag,
                });
            }
        });
        column.append(&to);
    }

    let using = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let label = gtk::Label::builder()
        .label(gettextrs::gettext("Use This Step"))
        .xalign(0.0)
        .hexpand(true)
        .build();
    let switch = gtk::Switch::builder()
        .active(step.on)
        .name(format!("step-{index}-on"))
        .build();
    switch.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "Use This Step",
    ))]);
    switch.connect_active_notify({
        let send = send(Some(index));
        move |switch| {
            send(Edit::Switch {
                step: index,
                on: switch.is_active(),
            })
        }
    });
    using.append(&label);
    using.append(&switch);
    column.append(&using);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    buttons.add_css_class("linked");
    let button = |label: String, name: &str, sensitive: bool, then: Option<usize>, change: Edit| {
        let button = gtk::Button::builder()
            .label(&label)
            .sensitive(sensitive)
            .hexpand(true)
            .name(format!("step-{index}-{name}"))
            .build();
        let send = send(then);
        button.connect_clicked(move |_| send(change.clone()));
        buttons.append(&button);
        button
    };
    let earlier = index.saturating_sub(1);
    button(
        gettextrs::gettext("Earlier"),
        "up",
        step.can_move_up,
        Some(earlier),
        Edit::Move {
            from: index,
            to: earlier,
        },
    );
    button(
        gettextrs::gettext("Later"),
        "down",
        step.can_move_down,
        Some(index + 1),
        Edit::Move {
            from: index,
            to: index + 1,
        },
    );
    let remove = button(
        gettextrs::gettext("Remove"),
        "remove",
        true,
        None,
        Edit::Remove(index),
    );
    remove.add_css_class("destructive-action");
    column.append(&buttons);

    gtk::Popover::builder().child(&column).build()
}

/// The line under the Steps heading in this view.
pub fn description() -> String {
    gettextrs::gettext(
        "Each step works on what the one before it wrote. Click a step to change it.",
    )
}
