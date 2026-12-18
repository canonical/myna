//! Setup triggers and shortcut recording.

use super::chips::{change, chip_content, menu_item, name_menu, popover_list, popover_note};
use crate::graphs_view;
use crate::processing_ui::ProcessingUi;
use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_graphs::graphs::{Graph, Trigger};
use std::rc::Rc;

pub(super) fn trigger_icon(trigger: Option<&Trigger>) -> &'static str {
    match trigger {
        Some(Trigger::Shortcut { .. }) => "input-keyboard-symbolic",
        _ => "media-playback-start-symbolic",
    }
}

/// A trigger as the chip says it: a recorded shortcut by its keys.
pub(super) fn trigger_label(trigger: Option<&Trigger>) -> String {
    match trigger {
        Some(Trigger::Shortcut { keys: Some(keys) }) => crate::shortcut_ui::key_label(keys),
        other => other.map(graphs_view::trigger).unwrap_or_default(),
    }
}

/// What starts a dictation setup: the dictation shortcut, or one recorded
/// for it alone.
pub(crate) fn trigger_chip(ui: &Rc<ProcessingUi>, graph: &Graph) -> gtk::MenuButton {
    trigger_chip_with(ui, graph, true)
}

/// Editor rows spell out the shared shortcut and need no decorative icon.
pub(crate) fn trigger_chip_with(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    icon: bool,
) -> gtk::MenuButton {
    // TRANSLATORS: the trigger chip read aloud; {trigger} is what starts the setup.
    let frame = gettextrs::gettext("{trigger}, trigger, choose another");
    let current = graphs_view::trigger_of(graph);
    let label = if !icon && matches!(current, Some(Trigger::Shortcut { keys: None })) {
        gettextrs::gettext("Dictation Shortcut")
    } else {
        trigger_label(current.as_ref())
    };
    let popover = gtk::Popover::new();
    let list = popover_list();
    let own = menu_item(
        &gettextrs::gettext("Dictation Shortcut"),
        "input-keyboard-symbolic",
        matches!(current, Some(Trigger::Shortcut { keys: None })),
    );
    own.connect_clicked({
        let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
        move |_| {
            popover.popdown();
            if let Some(ui) = ui.upgrade() {
                change(&ui, &id, |graph| graph.trigger = None);
            }
        }
    });
    list.append(&own);
    let recorded = match &current {
        Some(Trigger::Shortcut { keys: Some(keys) }) => Some(keys.clone()),
        _ => None,
    };
    let record = menu_item(
        &recorded.as_deref().map_or_else(
            || gettextrs::gettext("Record Shortcut…"),
            crate::shortcut_ui::key_label,
        ),
        "media-record-symbolic",
        recorded.is_some(),
    );
    record.connect_clicked({
        let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
        move |button| {
            popover.popdown();
            record_shortcut(&ui, &id, button.upcast_ref());
        }
    });
    list.append(&record);
    list.append(&popover_note(&gettextrs::gettext(
        "Pressing a recorded shortcut starts a dictation with this setup, whichever one the dictation shortcut runs.",
    )));
    popover.set_child(Some(&list));
    let button = gtk::MenuButton::builder()
        .child(&chip_content(
            &label,
            icon.then(|| trigger_icon(current.as_ref())),
        ))
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "trigger"])
        .build();
    name_menu(&button, &frame.replace("{trigger}", &label));
    button
}

/// Ask for the keys that start graph `id`: a chord with Ctrl, Alt or Super,
/// or a function or media key, as the dictation shortcut takes. Escape or
/// closing keeps what there was.
pub(super) fn record_shortcut(ui: &std::rc::Weak<ProcessingUi>, id: &str, over: &gtk::Widget) {
    let dialog = adw::AlertDialog::new(
        Some(&gettextrs::gettext("Record Shortcut")),
        Some(&gettextrs::gettext(
            "Press the keys to use, or Escape to cancel.",
        )),
    );
    dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let (ui, id, dialog) = (std::rc::Weak::clone(ui), id.to_owned(), dialog.downgrade());
        move |_, key, _, state| {
            let Some(dialog) = dialog.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match crate::shortcut_ui::capture_key(key, state) {
                crate::shortcut_ui::Capture::Cancel => {
                    dialog.close();
                }
                crate::shortcut_ui::Capture::Ignore => return glib::Propagation::Stop,
                crate::shortcut_ui::Capture::Take(keys) => {
                    dialog.close();
                    if let Some(ui) = ui.upgrade() {
                        claim_keys(&ui, &id, keys);
                    }
                }
            }
            glib::Propagation::Stop
        }
    });
    dialog.add_controller(keys);
    // A dialog with a button of its own has the focus that key events need;
    // a bare one took no key on libadwaita 1.5.
    let window = ui.upgrade().and_then(|ui| ui.root());
    match window.as_ref() {
        Some(window) => dialog.present(Some(window)),
        None => dialog.present(Some(over)),
    }
}

/// Give graph `id` the recorded `keys`, unless Myna or the desktop holds
/// them: another of Myna's shortcuts refuses, a reserved desktop key
/// refuses, and one the desktop gives up is replaced once the user agrees.
pub(super) fn claim_keys(ui: &Rc<ProcessingUi>, id: &str, keys: String) {
    let desktop = crate::platform::Platform::current().activation();
    let Ok(chord) = myna_platform::activation::Accelerator::parse(&keys) else {
        return;
    };
    let label = crate::shortcut_ui::key_label(&keys);
    let dictation = desktop.as_ref().and_then(|d| d.binding().ok().flatten());
    let toast = |text: String| ui.toast(adw::Toast::new(&text));
    match crate::setup_keys::taken(&ui.processing(), dictation.as_ref(), id, &chord) {
        Some(crate::setup_keys::Taken::Dictation) => {
            return toast(
                gettextrs::gettext("{keys} is the dictation shortcut. Press a different shortcut.")
                    .replace("{keys}", &label),
            );
        }
        Some(crate::setup_keys::Taken::Setup(name)) => {
            return toast(
                gettextrs::gettext("{keys} already starts “{setup}”. Press a different shortcut.")
                    .replace("{keys}", &label)
                    .replace("{setup}", &name),
            );
        }
        None => {}
    }
    let conflict = desktop
        .as_ref()
        .and_then(|d| d.conflicts(&chord).ok())
        .and_then(|found| found.into_iter().next());
    let Some(conflict) = conflict else {
        return store_keys(ui, id, keys);
    };
    if conflict.reserved {
        return toast(
            gettextrs::gettext("{keys} is reserved for “{action}”. Press a different shortcut.")
                .replace("{keys}", &label)
                .replace("{action}", &conflict.action),
        );
    }
    let body = gettextrs::gettext(
        "{keys} is already used for “{action}”. Replacing it removes it from there.",
    )
    .replace("{keys}", &label)
    .replace("{action}", &conflict.action);
    let alert = adw::AlertDialog::new(Some(&gettextrs::gettext("Replace Shortcut?")), Some(&body));
    alert.add_response("cancel", &gettextrs::gettext("Cancel"));
    alert.add_response("replace", &gettextrs::gettext("Replace"));
    alert.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    alert.set_close_response("cancel");
    alert.connect_response(None, {
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |_, response| {
            let Some(ui) = ui.upgrade().filter(|_| response == "replace") else {
                return;
            };
            if desktop
                .as_ref()
                .is_some_and(|d| d.release(&conflict).is_ok())
            {
                store_keys(&ui, &id, keys.clone());
            } else {
                ui.toast(adw::Toast::new(&gettextrs::gettext(
                    "Could not set up the shortcut",
                )));
            }
        }
    });
    alert.present(ui.root().as_ref());
}

/// Store `keys` as graph `id`'s trigger. Its own keys run it; the dictation
/// shortcut then runs Nothing rather than it twice.
pub(super) fn store_keys(ui: &Rc<ProcessingUi>, id: &str, keys: String) {
    let mut processing = ui.processing();
    processing.deactivate(id);
    if let Some(graph) = processing.graph_mut(id) {
        graph.trigger = Some(Trigger::Shortcut { keys: Some(keys) });
        ui.write(&processing);
    }
}
