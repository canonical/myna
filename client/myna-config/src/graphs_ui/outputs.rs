//! Output choices and file grants.

use super::cards::sink_icon;
use super::chips::{
    change, chip_content, menu_item, menu_item_noted, name_menu, popover_list, popover_note,
};
use crate::graphs_view;
use crate::processing_ui::ProcessingUi;
use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_graphs::graphs::{self, Graph, Kind, Output, Sink};
use std::path::Path;
use std::rc::Rc;

/// Under the greyed clipboard row: turn on its owner, then refill the menu.
pub(super) fn turn_on_button(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    index: Option<usize>,
    popover: &gtk::Popover,
) -> gtk::Button {
    let button = menu_item(
        &gettextrs::gettext("Turn On Copying"),
        "system-run-symbolic",
        false,
    );
    button.connect_clicked({
        let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
        move |button| {
            button.set_sensitive(false);
            let (ui, id, popover) = (std::rc::Weak::clone(&ui), id.clone(), popover.clone());
            glib::spawn_future_local(async move {
                let components = crate::platform::Platform::current().components();
                let done = crate::platform::enable_clipboard_host(components.as_ref()).await;
                let Some(ui) = ui.upgrade() else { return };
                let Some(graph) = ui.processing().graph(&id).cloned() else {
                    return;
                };
                let clipboard = crate::platform::Platform::current().clipboard();
                match (done, clipboard) {
                    (Ok(()), Ok(())) => {}
                    (Ok(()), Err(_)) => ui.toast(adw::Toast::new(&gettextrs::gettext(
                        "Turned on. Copying starts the next time you log in.",
                    ))),
                    (Err(_), _) => {
                        ui.toast(adw::Toast::new(&gettextrs::gettext("Could not turn it on")));
                    }
                }
                popover.set_child(Some(&sink_menu_with(
                    &ui, &graph, index, &popover, clipboard,
                )));
            });
        }
    });
    button
}

/// Every output a graph can send its text to, as a menu: picking one sets
/// output `index`, or adds one when there is no index.
pub(crate) fn sink_menu(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    index: Option<usize>,
    popover: &gtk::Popover,
) -> gtk::Box {
    let clipboard = crate::platform::Platform::current().clipboard();
    sink_menu_with(ui, graph, index, popover, clipboard)
}

pub(super) fn sink_menu_with(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    index: Option<usize>,
    popover: &gtk::Popover,
    clipboard: Result<(), graphs_view::ClipboardWhy>,
) -> gtk::Box {
    let list = popover_list();
    let current = index.and_then(|i| graph.outputs.get(i)).map(|o| &o.sink);
    let set = |sink: Sink| {
        let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
        move || {
            if let Some(ui) = ui.upgrade() {
                change(&ui, &id, |graph| {
                    match index.and_then(|i| graph.outputs.get_mut(i)) {
                        Some(output) => output.sink = sink.clone(),
                        None => graph.outputs.push(Output {
                            sink: sink.clone(),
                            steps: Vec::new(),
                        }),
                    }
                });
            }
        }
    };
    for sink in [Sink::Type, Sink::Clipboard, Sink::Captions, Sink::Speak] {
        if !graphs_view::shows_output(graph, &sink) {
            continue;
        }
        let note = match (&sink, clipboard) {
            (Sink::Speak, _) => Some(graphs_view::speak_note()),
            (Sink::Clipboard, Err(why)) => Some(graphs_view::clipboard_why(why)),
            (Sink::Captions, _) if graph.kind != Kind::Captions => {
                Some(graphs_view::captions_sink_note())
            }
            _ => None,
        };
        let item = menu_item_noted(
            &graphs_view::sink(&sink),
            note.as_deref(),
            sink_icon(&sink),
            current == Some(&sink),
        );
        // Typing, files, reading aloud and, where something owns it, the
        // clipboard run today: the rest are shown, not offered.
        let free = graphs_view::sink_free(graph, index, &sink);
        item.set_sensitive(
            free && match sink {
                Sink::Type | Sink::Speak => true,
                Sink::Clipboard => clipboard.is_ok(),
                Sink::Captions => graph.kind == Kind::Captions,
                Sink::File { .. } => false,
            },
        );
        let (picked, closing) = (set(sink.clone()), popover.clone());
        item.connect_clicked(move |_| {
            closing.popdown();
            picked();
        });
        list.append(&item);
        if sink == Sink::Clipboard && free {
            if let Err(why) = clipboard {
                if why != graphs_view::ClipboardWhy::Desktop {
                    list.append(&turn_on_button(ui, graph, index, popover));
                }
            }
        }
    }
    append_file_choices(ui, graph, index, popover, current, &list);
    match graph.kind {
        Kind::File => list.append(&popover_note(&gettextrs::gettext(
            "A file's text can be copied or saved to a file.",
        ))),
        Kind::Captions => list.append(&popover_note(&gettextrs::gettext(
            "Captions can show on the screen or be saved to a file.",
        ))),
        Kind::Dictation => {}
    }
    list
}

fn append_file_choices(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    index: Option<usize>,
    popover: &gtk::Popover,
    current: Option<&Sink>,
    list: &gtk::Box,
) {
    // A file the user picks: the pick is also the daemon's access to it.
    // A new file is made by the save chooser, an existing one is added to
    // by the open chooser, so neither ever says "replace" of a file Myna
    // only appends to.
    let free = graphs_view::sink_free(
        graph,
        index,
        &Sink::File {
            path: String::new(),
            grant: None,
        },
    );
    let was = match current {
        Some(Sink::File { path, .. }) => Some(path.clone()),
        _ => None,
    };
    for (label, mode) in [
        (gettextrs::gettext("Save to a New File…"), PickMode::New),
        (
            gettextrs::gettext("Add to an Existing File…"),
            PickMode::Existing,
        ),
    ] {
        let item = menu_item(
            &label,
            if mode == PickMode::New {
                "document-save-symbolic"
            } else {
                "document-open-symbolic"
            },
            false,
        );
        item.set_sensitive(free);
        item.connect_clicked({
            let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
            let was = was.clone();
            move |_| {
                popover.popdown();
                pick_file(&ui, &id, index, was.as_deref(), mode);
            }
        });
        list.append(&item);
    }
    // A file setup may have none: it then saves a text file.
    let removable = graph.outputs.len() > 1 || graph.kind == Kind::File;
    if let Some(i) = index.filter(|_| removable) {
        list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let remove = menu_item(
            &gettextrs::gettext("Remove This Output"),
            "user-trash-symbolic",
            false,
        );
        remove.connect_clicked({
            let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
            move |_| {
                popover.popdown();
                if let Some(ui) = ui.upgrade() {
                    change(&ui, &id, |graph| {
                        if i < graph.outputs.len() {
                            graph.outputs.remove(i);
                        }
                    });
                }
            }
        });
        list.append(&remove);
    }
}

/// Which chooser a file output is picked in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PickMode {
    /// The save chooser: a name for a file that is not there. A name that
    /// is, which the chooser has asked the person to replace, is emptied.
    New,
    /// The open chooser: a file that is there, which is added to.
    Existing,
}

/// Ask for the file: the chooser, then the daemon's access to what it
/// returns. A pick the daemon cannot use is not added.
fn pick_file(
    ui: &std::rc::Weak<ProcessingUi>,
    id: &str,
    index: Option<usize>,
    was: Option<&str>,
    mode: PickMode,
) {
    let Some(strong) = ui.upgrade() else { return };
    let was = was.map(Path::new);
    let dialog = gtk::FileDialog::builder().build();
    if mode == PickMode::New {
        dialog.set_title(&gettextrs::gettext("Save Text to a New File"));
        dialog.set_accept_label(Some(&gettextrs::gettext("Save to This File")));
        dialog.set_initial_name(Some(graphs::DEFAULT_OUTPUT_FILE));
    } else {
        dialog.set_title(&gettextrs::gettext("Add Text to a File"));
        dialog.set_accept_label(Some(&gettextrs::gettext("Add to This File")));
    }
    if let Some(folder) = was.and_then(Path::parent).filter(|p| p.is_absolute()) {
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
    }
    let (ui, id) = (std::rc::Weak::clone(ui), id.to_owned());
    let window = strong.root().and_downcast::<gtk::Window>();
    let done = move |chosen: Result<gio::File, glib::Error>| {
        // A dismissed chooser is an error that says nothing.
        let Some(path) = chosen.ok().and_then(|f| f.path()) else {
            return;
        };
        glib::spawn_future_local(async move {
            let granted = crate::file_grant::grant(&path, mode == PickMode::New).await;
            file_granted(&ui, &id, index, &path, granted);
        });
    };
    if mode == PickMode::New {
        dialog.save(window.as_ref(), gio::Cancellable::NONE, done);
    } else {
        dialog.open(window.as_ref(), gio::Cancellable::NONE, done);
    }
}

/// Add the picked file as an output when the daemon can open it; otherwise
/// say so and leave the setup as it was.
pub(crate) fn file_granted(
    ui: &std::rc::Weak<ProcessingUi>,
    id: &str,
    index: Option<usize>,
    picked: &Path,
    granted: Result<std::path::PathBuf, crate::file_grant::GrantError>,
) {
    let Some(ui) = ui.upgrade() else { return };
    match granted {
        Ok(grant) => {
            let sink = graphs::picked_file(picked, &grant);
            change(&ui, id, |graph| {
                match index.and_then(|i| graph.outputs.get_mut(i)) {
                    Some(output) => output.sink = sink,
                    None => graph.outputs.push(Output {
                        sink,
                        steps: Vec::new(),
                    }),
                }
            });
        }
        Err(e) => {
            myna_core::info_log!("config", "file output {picked:?} not granted: {e}");
            // TRANSLATORS: {file} is a file's name; it was not added as an output.
            let said = gettextrs::gettext("Not added: Myna cannot save to {file}");
            let file = picked.file_name().unwrap_or_default().to_string_lossy();
            ui.toast(adw::Toast::new(&said.replace("{file}", &file)));
        }
    }
}

/// Where the text goes; its menu switches it to another output.
pub(super) fn output_chip(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    index: usize,
    sink: &Sink,
) -> gtk::MenuButton {
    let label = graphs_view::sink_short(sink);
    let popover = gtk::Popover::new();
    popover.set_child(Some(&sink_menu(ui, graph, Some(index), &popover)));
    let button = gtk::MenuButton::builder()
        .child(&chip_content(&label, Some(sink_icon(sink))))
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["chip", "output"])
        .build();
    // TRANSLATORS: an output's chip read aloud; {output} is where text goes.
    let frame = gettextrs::gettext("{output}, output, choose another");
    name_menu(
        &button,
        &frame.replace("{output}", &graphs_view::sink(sink)),
    );
    button
}

/// What a file setup with no output of its own does: it saves a text file.
pub(super) fn text_file_chip() -> gtk::Box {
    let label = graphs_view::text_file_output();
    let chip = chip_content(&label, Some("document-save-symbolic"));
    chip.add_css_class("chip");
    chip.add_css_class("output");
    chip.set_tooltip_text(Some(&graphs_view::text_file_note()));
    chip
}

/// The chip that adds another output: the same menu, for a new one.
pub(super) fn add_output_chip(ui: &Rc<ProcessingUi>, graph: &Graph) -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    popover.set_child(Some(&sink_menu(ui, graph, None, &popover)));
    let button = gtk::MenuButton::builder()
        .child(&chip_content(
            &gettextrs::gettext("Add Output"),
            Some("list-add-symbolic"),
        ))
        .popover(&popover)
        .css_classes(["chip", "add"])
        .build();
    // TRANSLATORS: the add-output chip read aloud; {setup} is the setup's name.
    let frame = gettextrs::gettext("Add an output to {setup}");
    name_menu(
        &button,
        &frame.replace("{setup}", &graphs_view::name(graph)),
    );
    button
}
