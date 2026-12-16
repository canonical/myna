//! Live audio-source chips and menus.

use super::chips::{change, chip_content_with, menu_item_noted, name_menu, popover_list};
use crate::processing_ui::ProcessingUi;
use gtk4 as gtk;
use gtk4::glib;
use libadwaita::prelude::*;
use myna_graphs::graphs::{Graph, Source};
use std::cell::RefCell;
use std::rc::Rc;

/// Where the audio comes from. The menu lists what the sound server has now,
/// by what the setup can use, and follows it while open; a source that is
/// stored but gone stays on it, flagged.
pub(crate) fn source_chip(ui: &Rc<ProcessingUi>, graph: &Graph) -> gtk::MenuButton {
    source_chip_with(ui, graph, true)
}

pub(crate) fn source_chip_with(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    wrap: bool,
) -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    let button = gtk::MenuButton::builder()
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "source"])
        .build();
    // What was last drawn from, so an unchanged graph redraws nothing.
    let drawn: Rc<RefCell<Option<Option<Vec<myna_audio::AudioNode>>>>> = Rc::default();
    let refresh = Rc::new({
        let (ui, id, kind, stored) = (
            Rc::downgrade(ui),
            graph.id.clone(),
            graph.kind,
            graph.source.clone(),
        );
        let (button, popover, drawn) = (button.downgrade(), popover.downgrade(), drawn);
        move |force: bool| {
            let (Some(ui), Some(button), Some(popover)) =
                (ui.upgrade(), button.upgrade(), popover.upgrade())
            else {
                return;
            };
            let nodes = ui.source_nodes();
            if !force && drawn.borrow().as_ref() == Some(&nodes) {
                return;
            }
            let (label, present) = crate::sources::describe(nodes.as_deref(), &stored);
            // Short on the chip, so a whole graph fits a line. The chip
            // always names its source; not being there is told by the
            // tooltip and the spoken name, never by the label.
            let short = match &stored {
                Source::DefaultMic => gettextrs::gettext("Microphone"),
                Source::Mic { .. } | Source::App { .. } | Source::File => label.clone(),
            };
            button.set_child(Some(&chip_content_with(&short, None, wrap)));
            let said = crate::sources::spoken(&label, present);
            // TRANSLATORS: the source chip read aloud; {source} is where audio comes from.
            let frame = gettextrs::gettext("{source}, source, choose another");
            name_menu(&button, &frame.replace("{source}", &said));
            button.set_tooltip_text(Some(&if present {
                gettextrs::gettext("Where the audio comes from")
            } else {
                crate::sources::not_connected()
            }));
            popover.set_child(Some(&source_list(
                &ui,
                &id,
                &crate::sources::sections(kind, nodes.as_deref(), &stored),
                &stored,
                &popover,
            )));
            *drawn.borrow_mut() = Some(nodes);
        }
    });
    refresh(true);
    popover.connect_show({
        let refresh = Rc::clone(&refresh);
        move |_| refresh(true)
    });
    // Devices and applications come and go, and the sound server may still
    // be answering when the card is drawn.
    glib::timeout_add_local(std::time::Duration::from_millis(500), {
        let (button, rooted) = (button.downgrade(), std::cell::Cell::new(false));
        move || {
            let Some(button) = button.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if button.root().is_some() {
                rooted.set(true);
            } else if rooted.get() {
                // The card was replaced.
                return glib::ControlFlow::Break;
            }
            refresh(false);
            glib::ControlFlow::Continue
        }
    });
    button
}

/// The menu's lines: a heading per group, an item per source, the setup's
/// own ticked.
pub(super) fn source_list(
    ui: &Rc<ProcessingUi>,
    id: &str,
    sections: &[crate::sources::Section],
    stored: &Source,
    popover: &gtk::Popover,
) -> gtk::ScrolledWindow {
    let list = popover_list();
    for section in sections {
        list.append(
            &gtk::Label::builder()
                .label(section.group.title())
                .xalign(0.0)
                .css_classes(["dim-label", "source-group"])
                .build(),
        );
        for entry in &section.entries {
            let icon = match section.group {
                crate::sources::Group::Microphones => "audio-input-microphone-symbolic",
                crate::sources::Group::Applications => "applications-multimedia-symbolic",
            };
            let note = (!entry.note.is_empty()).then_some(entry.note.as_str());
            let item = menu_item_noted(&entry.label, note, icon, &entry.source == stored);
            item.connect_clicked({
                let (ui, id, source, popover) = (
                    Rc::downgrade(ui),
                    id.to_owned(),
                    entry.source.clone(),
                    popover.clone(),
                );
                move |_| {
                    popover.popdown();
                    if let Some(ui) = ui.upgrade() {
                        change(&ui, &id, |graph| {
                            crate::graph_edit::retarget(graph, source.clone());
                        });
                    }
                }
            });
            list.append(&item);
        }
    }
    gtk::ScrolledWindow::builder()
        .child(&list)
        .propagate_natural_height(true)
        .max_content_height(360)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
}
