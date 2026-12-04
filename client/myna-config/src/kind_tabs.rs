//! The Captions and Transcribe tabs: what each is for, the setups of its
//! kind and the way to edit only those (`graphs_ui::open` with the kind).
//! Captions do not run yet and the tab says so; Transcribe says how to
//! hand it a file and has a button for it.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::graphs::Kind;

use crate::processing_ui::{describe, ProcessingUi};
use crate::step_view;

/// A tab's list of its kind's setups, refilled whenever the store changes.
pub struct Tab {
    kind: Kind,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
}

/// Fill `nav` with the tab of `kind`'s setups, which `ui` keeps current.
pub fn install(ui: &Rc<ProcessingUi>, nav: &adw::NavigationView, kind: Kind) {
    let page = adw::PreferencesPage::new();
    let intro = adw::PreferencesGroup::new();
    match kind {
        Kind::Captions => {
            intro.set_title(&gettextrs::gettext("Live Captions"));
            intro.set_description(Some(&gettextrs::gettext(
                "Captions show what is said on your computer as text on the screen.",
            )));
            intro.add(
                &adw::ActionRow::builder()
                    .title(gettextrs::gettext("Captions do not run yet"))
                    .subtitle(gettextrs::gettext(
                        "Setups you make here are kept for when they do",
                    ))
                    .build(),
            );
        }
        Kind::File => {
            intro.set_title(&gettextrs::gettext("Transcribe Files"));
            intro.set_description(Some(&gettextrs::gettext(
                "Turn a recording into text on this computer. Drop an audio or \
                 video file on this window, or in Files choose Open With, then \
                 Transcribe with Myna.",
            )));
            intro.add(&choose_row());
        }
        Kind::Dictation => {}
    }
    page.add(&intro);

    let group = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Setups"))
        .build();
    page.add(&group);
    let tab = Rc::new(Tab {
        kind,
        group,
        rows: RefCell::default(),
    });

    let edit = adw::PreferencesGroup::new();
    edit.add(&edit_row(ui, kind));
    page.add(&edit);

    let title = match kind {
        Kind::Captions => gettextrs::gettext("Captions"),
        _ => gettextrs::gettext("Transcribe"),
    };
    nav.replace(&[adw::NavigationPage::builder()
        .title(title)
        .child(&page)
        .build()]);
    ui.add_tab(nav, tab.clone());
    tab.refresh(ui);
}

/// Which setup a file chosen or dropped on the tab runs through, as
/// `transcribe::setup_for` picks it.
fn files_note(graphs: &myna_core::graphs::Graphs) -> String {
    match crate::transcribe::setup_for(graphs) {
        // TRANSLATORS: {setup} is a setup's name, such as "Meeting recordings".
        Some(graph) => gettextrs::gettext("A file given on this tab runs through {setup}.")
            .replace("{setup}", &crate::graphs_view::name(graph)),
        None => gettextrs::gettext("There is no setup to run a file through."),
    }
}

/// The row that opens a file chooser, which transcribes what it returns.
fn choose_row() -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Choose File…"))
        .subtitle(gettextrs::gettext("Audio or video"))
        .activatable(true)
        .build();
    let icon = gtk::Image::from_icon_name("document-open-symbolic");
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.add_suffix(&icon);
    row.connect_activated(|row| crate::transcribe_ui::choose(row.upcast_ref()));
    row
}

/// The row that pushes the editor of `kind`'s setups.
fn edit_row(ui: &Rc<ProcessingUi>, kind: Kind) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Edit Setups"))
        .subtitle(match kind {
            Kind::Captions => {
                gettextrs::gettext("Choose what captions listen to and do to the words")
            }
            _ => gettextrs::gettext("Choose what a file goes through and where the text is saved"),
        })
        .activatable(true)
        .build();
    let arrow = gtk::Image::from_icon_name("go-next-symbolic");
    arrow.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.add_suffix(&arrow);
    row.connect_activated({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                crate::graphs_ui::open(&ui, kind);
            }
        }
    });
    row
}

impl Tab {
    pub(crate) fn refresh(&self, ui: &Rc<ProcessingUi>) {
        let focused = self.focused_row();
        for row in self.rows.borrow_mut().drain(..) {
            self.group.remove(&row);
        }
        let (world, dictated) = (ui.world(), ui.dictated());
        if self.kind == Kind::File {
            self.group
                .set_description(Some(&files_note(&ui.processing())));
        }
        let mut rows = Vec::new();
        for graph in ui
            .processing()
            .graphs
            .iter()
            .filter(|g| g.kind == self.kind)
        {
            let lines = step_view::lines(graph, &dictated, &world);
            // Captions run nothing yet: say that, not what their steps would do.
            let what = match self.kind {
                Kind::Captions => crate::graphs_view::status(graph, false),
                _ => crate::processing_ui::summary(graph, &lines, &world, &dictated),
            };
            let name = crate::graphs_view::name(graph);
            let row = adw::ActionRow::builder()
                .title(&name)
                .subtitle(&what)
                .use_markup(false)
                .activatable(true)
                .name(&graph.id)
                .build();
            let arrow = gtk::Image::from_icon_name("go-next-symbolic");
            arrow.set_accessible_role(gtk::AccessibleRole::Presentation);
            row.add_suffix(&arrow);
            describe(row.upcast_ref(), &what);
            row.connect_activated({
                let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
                move |_| {
                    if let Some(ui) = ui.upgrade() {
                        crate::graph_editor_ui::open(&ui, &id);
                    }
                }
            });
            self.group.add(&row);
            rows.push(row);
        }
        if rows.is_empty() {
            let none = adw::ActionRow::builder()
                .title(gettextrs::gettext("No setups yet"))
                .build();
            self.group.add(&none);
            rows.push(none);
        }
        if let Some(name) = focused {
            if let Some(row) = rows.iter().find(|r| r.widget_name() == name) {
                row.grab_focus();
            }
        }
        *self.rows.borrow_mut() = rows;
    }

    fn focused_row(&self) -> Option<String> {
        let root = self.group.root()?;
        let window = root.downcast_ref::<gtk::Window>()?;
        let focus = gtk::prelude::GtkWindowExt::focus(window)?;
        self.rows
            .borrow()
            .iter()
            .find(|row| focus.is_ancestor(*row) || &focus == row.upcast_ref::<gtk::Widget>())
            .map(|row| row.widget_name().to_string())
            .filter(|name| !name.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed};
    use myna_core::graphs::{Graph, Graphs};

    fn tab_of(graphs: &Graphs, kind: Kind) -> (Rc<ProcessingUi>, adw::NavigationView) {
        let (ui, _page) = installed(graphs);
        let nav = adw::NavigationView::new();
        install(&ui, &nav, kind);
        (ui, nav)
    }

    fn texts(nav: &adw::NavigationView) -> Vec<String> {
        let page = nav.visible_page().expect("a page");
        let mut widgets = Vec::new();
        all(page.upcast_ref(), &mut widgets);
        widgets
            .iter()
            .filter_map(|w| {
                w.downcast_ref::<gtk::Label>()
                    .map(|l| l.label().to_string())
            })
            .collect()
    }

    fn with_kinds() -> Graphs {
        let mut graphs = Graphs::shipped();
        for (id, kind) in [("Subs", Kind::Captions), ("Files", Kind::File)] {
            let mut other = Graph::new(id, id, vec![]);
            other.kind = kind;
            graphs.graphs.push(other);
        }
        graphs
    }

    #[test]
    fn the_captions_tab_lists_caption_setups_and_says_it_does_not_run() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, nav) = tab_of(&with_kinds(), Kind::Captions);
            let shown = texts(&nav);
            assert!(shown.contains(&"Subs".to_owned()), "{shown:?}");
            assert!(!shown.contains(&"Files".to_owned()));
            assert!(!shown.contains(&"Clean and tidy".to_owned()));
            assert!(shown.contains(&"Captions do not run yet".to_owned()));
            assert!(shown.contains(&"Edit Setups".to_owned()));
        });
    }

    #[test]
    fn the_transcribe_tab_lists_file_setups_and_says_how_to_use_it() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, nav) = tab_of(&with_kinds(), Kind::File);
            let shown = texts(&nav);
            assert!(shown.contains(&"Files".to_owned()), "{shown:?}");
            assert!(!shown.contains(&"Subs".to_owned()));
            assert!(shown.iter().any(|t| t.contains("Transcribe with Myna")));
            assert!(shown.contains(&"Choose File…".to_owned()));
        });
    }

    #[test]
    fn the_transcribe_tab_names_the_setup_a_file_runs_through() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, nav) = tab_of(&with_kinds(), Kind::File);
            let shown = texts(&nav);
            assert!(
                shown.contains(&"A file given on this tab runs through Files.".to_owned()),
                "{shown:?}"
            );
            assert!(!shown.iter().any(|t| t.contains("first setup listed")));
        });
    }

    #[test]
    fn a_tab_without_setups_says_so_and_follows_the_store() {
        crate::ui::on_gtk_thread(|| {
            let (ui, nav) = tab_of(&Graphs::shipped(), Kind::Captions);
            assert!(texts(&nav).contains(&"No setups yet".to_owned()));
            ui.add_graph(Kind::Captions);
            let shown = texts(&nav);
            assert!(!shown.contains(&"No setups yet".to_owned()), "{shown:?}");
            assert!(shown.contains(&"New setup".to_owned()));
        });
    }

    #[test]
    fn edit_setups_opens_only_that_kinds_page() {
        crate::ui::on_gtk_thread(|| {
            let (ui, nav) = tab_of(&with_kinds(), Kind::File);
            let mut widgets = Vec::new();
            all(nav.visible_page().unwrap().upcast_ref(), &mut widgets);
            let edit = widgets
                .into_iter()
                .filter_map(|w| w.downcast::<adw::ActionRow>().ok())
                .find(|r| r.title() == "Edit Setups")
                .expect("the row");
            ActionRowExt::activate(&edit);
            assert_eq!(ui.advanced.borrow().len(), 1);
            assert_eq!(ui.advanced.borrow()[0].kind(), Kind::File);
        });
    }
}
