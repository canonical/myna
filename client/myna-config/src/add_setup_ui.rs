//! The Add Setup menu: the ready-made setups of a kind, then a blank one.

use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::graphs::{self, Kind};

use crate::graphs_ui::{menu_item_noted, popover_list};
use crate::graphs_view;
use crate::processing_ui::ProcessingUi;

/// The Add Setup button of `kind`'s setups.
pub fn button(ui: &Rc<ProcessingUi>, kind: Kind) -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    let add = gtk::MenuButton::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("list-add-symbolic")
                .label(gettextrs::gettext("Add Setup"))
                .build(),
        )
        .valign(gtk::Align::Center)
        .popover(&popover)
        .css_classes(["flat"])
        .build();
    let fill = {
        let ui = Rc::downgrade(ui);
        move |popover: &gtk::Popover| {
            if let Some(ui) = ui.upgrade() {
                popover.set_child(Some(&menu(&ui, kind, popover)));
            }
        }
    };
    fill(&popover);
    popover.connect_show(fill);
    crate::graphs_ui::name_menu(&add, &gettextrs::gettext("Add Setup"));
    add
}

/// The ready-made setups, each saying what it does, and Start from
/// Scratch. A ready-made setup added again is a copy while one is stored.
fn menu(ui: &Rc<ProcessingUi>, kind: Kind, popover: &gtk::Popover) -> gtk::Box {
    let list = popover_list();
    let ready = graphs::ready_made(kind);
    for shipped in &ready {
        let item = menu_item_noted(
            &graphs_view::name(shipped),
            graphs_view::blurb(shipped).as_deref(),
            "list-add-symbolic",
            false,
        );
        item.connect_clicked({
            let (ui, popover, id) = (Rc::downgrade(ui), popover.clone(), shipped.id.clone());
            move |_| {
                popover.popdown();
                if let Some(ui) = ui.upgrade() {
                    ui.add_ready_made(kind, &id);
                }
            }
        });
        list.append(&item);
    }
    if !ready.is_empty() {
        list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    }
    let scratch = menu_item_noted(
        &gettextrs::gettext("Start from scratch"),
        None,
        "document-new-symbolic",
        false,
    );
    scratch.connect_clicked({
        let (ui, popover) = (Rc::downgrade(ui), popover.clone());
        move |_| {
            popover.popdown();
            if let Some(ui) = ui.upgrade() {
                ui.add_graph(kind);
            }
        }
    });
    list.append(&scratch);
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed};
    use myna_core::graphs::Graphs;

    fn items(kind: Kind, graphs: &Graphs) -> (Rc<ProcessingUi>, Vec<gtk::Button>) {
        let (ui, _page) = installed(graphs);
        let menu = button(&ui, kind);
        let mut widgets = Vec::new();
        all(
            menu.popover().unwrap().child().unwrap().upcast_ref(),
            &mut widgets,
        );
        let buttons = widgets
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .collect();
        (ui, buttons)
    }

    fn labelled(buttons: &[gtk::Button], text: &str) -> gtk::Button {
        buttons
            .iter()
            .find(|b| {
                b.child().is_some_and(|c| {
                    let mut all_of = Vec::new();
                    all(&c, &mut all_of);
                    all_of.iter().any(|w| {
                        w.downcast_ref::<gtk::Label>()
                            .is_some_and(|l| l.label() == text)
                    })
                })
            })
            .cloned()
            .unwrap_or_else(|| panic!("{text} in the menu"))
    }

    fn of_kind(ui: &ProcessingUi, kind: Kind) -> Vec<myna_core::graphs::Graph> {
        ui.processing()
            .graphs
            .into_iter()
            .filter(|g| g.kind == kind)
            .collect()
    }

    #[test]
    fn the_captions_menu_lists_the_two_ready_made_setups_then_a_blank_one() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, buttons) = items(Kind::Captions, &Graphs::shipped());
            labelled(&buttons, "Caption a video or call");
            labelled(&buttons, "Caption everything you hear");
            labelled(&buttons, "Start from scratch");
            assert_eq!(buttons.len(), 3);
        });
    }

    #[test]
    fn a_file_menu_has_only_a_blank_setup() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, buttons) = items(Kind::File, &Graphs::shipped());
            labelled(&buttons, "Start from scratch");
            assert_eq!(buttons.len(), 1);
        });
    }

    #[test]
    fn a_ready_made_captions_setup_is_added_unswitched_and_off_the_microphone() {
        crate::ui::on_gtk_thread(|| {
            let (ui, buttons) = items(Kind::Captions, &Graphs::shipped());
            labelled(&buttons, "Caption a video or call").emit_clicked();
            let made = of_kind(&ui, Kind::Captions);
            assert_eq!(made.len(), 1);
            assert_eq!(made[0].id, "captions-call");
            assert_eq!(crate::captions_live::refusal(&made[0]), None);
            assert!(crate::captions_live::enabled(&ui.settings).is_empty());
        });
    }

    #[test]
    fn a_deleted_ready_made_setup_comes_back_as_shipped_and_a_kept_one_is_copied() {
        crate::ui::on_gtk_thread(|| {
            let (ui, buttons) = items(Kind::Captions, &Graphs::shipped());
            let add = labelled(&buttons, "Caption everything you hear");
            add.emit_clicked();
            let first = of_kind(&ui, Kind::Captions).remove(0);
            ui.delete(&first.id);
            assert!(of_kind(&ui, Kind::Captions).is_empty());
            add.emit_clicked();
            assert_eq!(of_kind(&ui, Kind::Captions)[0].id, first.id);

            let mut mine = of_kind(&ui, Kind::Captions).remove(0);
            mine.name = "Mine".into();
            let mut processing = ui.processing();
            *processing.graph_mut(&mine.id).unwrap() = mine.clone();
            ui.write(&processing);
            add.emit_clicked();
            let all_of = of_kind(&ui, Kind::Captions);
            assert_eq!(all_of.len(), 2);
            assert_eq!(all_of[0], mine, "the person's own is not touched");
            assert_ne!(all_of[1].id, mine.id);
            assert_eq!(all_of[1].name, "Caption everything you hear copy");
        });
    }
}
