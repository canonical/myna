//! The Captions and Transcribe tabs: what each is for and the setups of
//! its kind, whose rows open the setup editor (`graph_editor_ui::open`).
//! Captions say what they listen to, switch on per setup and open the
//! caption window; Transcribe says how to hand it a file and has a button
//! for it.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_graphs::graphs::Kind;
use myna_platform::captions::Surface;

use crate::processing_ui::{ProcessingUi, describe};
use myna_control::step_view;

/// A tab's list of its kind's setups, refilled whenever the store changes.
pub(crate) struct Tab {
    kind: Kind,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<Held>>,
}

/// A row of the tab, what it was built from and the switch inside it.
#[derive(Clone)]
struct Held {
    row: adw::ActionRow,
    key: String,
    switch: Option<gtk::Switch>,
}

/// Fill `nav` with the tab of `kind`'s setups, which `ui` keeps current.
pub(crate) fn install(ui: &Rc<ProcessingUi>, nav: &adw::NavigationView, kind: Kind) {
    let surface = crate::platform::Platform::current()
        .profile()
        .captions_surface();
    install_on(ui, nav, kind, surface);
}

/// [`install`] for captions drawn on `surface`.
pub(crate) fn install_on(
    ui: &Rc<ProcessingUi>,
    nav: &adw::NavigationView,
    kind: Kind,
    surface: Surface,
) {
    let page = adw::PreferencesPage::new();
    let intro = adw::PreferencesGroup::new();
    match kind {
        Kind::Captions => {
            intro.set_title(&gettextrs::gettext("Captions"));
            intro.set_description(Some(&gettextrs::gettext(
                "Captions show what is said on your computer as text on the screen.",
            )));
        }
        Kind::File => {
            intro.set_title(&gettextrs::gettext("Transcribe Files"));
            intro.set_description(Some(&gettextrs::gettext(
                "Turn a recording into text on this computer. Drop an audio or video file on this window, or in Files choose Open With, then Transcribe with Myna.",
            )));
            intro.add(&choose_row());
        }
        Kind::Dictation => {}
    }
    page.add(&intro);
    page.add(ui.switch_wait_for_page().group());

    let group = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Setups"))
        .build();
    if kind != Kind::Dictation {
        group.set_header_suffix(Some(&crate::add_setup_ui::button(ui, kind)));
    }
    page.add(&group);
    let tab = Rc::new(Tab {
        kind,
        group,
        rows: RefCell::default(),
    });

    if kind == Kind::Captions {
        if let Some(appearance) = crate::captions_look_ui::group(ui, surface) {
            page.add(&appearance);
        }
        if let Some(developer) = crate::captions_audio_ui::group(ui) {
            page.add(&developer);
        }
    }

    let title = match kind {
        Kind::Captions => gettextrs::gettext("Captions"),
        Kind::Dictation | Kind::File => gettextrs::gettext("Transcribe"),
    };
    nav.replace(&[adw::NavigationPage::builder()
        .title(title)
        .child(&page)
        .build()]);
    ui.add_tab(nav, Rc::clone(&tab));
    tab.refresh(ui);
}

/// Which setup a file chosen or dropped on the tab runs through, as
/// `transcribe::setup_for` picks it.
fn files_note(graphs: &myna_graphs::graphs::Graphs) -> String {
    match myna_control::transcribe::setup_for(graphs) {
        // TRANSLATORS: {setup} is a setup's name, such as "Meeting recordings".
        Some(graph) => gettextrs::gettext("A file given on this tab runs through {setup}.")
            .replace("{setup}", &myna_control::graphs_view::name(graph)),
        None => gettextrs::gettext("There is no setup to run a file through."),
    }
}

/// What a captions setup says when its File output cannot be saved: the
/// daemon's reason, which a pick of the file again fixes.
fn refused_save_row(why: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(why)
        .title_lines(0)
        .use_markup(false)
        .css_classes(["refused-save"])
        .build()
}

/// Let the button's words break over lines, so large text narrows it
/// instead of widening the window.
pub(crate) fn wrap_label(button: &gtk::Button) {
    if let Some(label) = button.child().and_downcast::<gtk::Label>() {
        label.set_wrap(true);
        label.set_justify(gtk::Justification::Center);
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

impl Tab {
    /// Show the setups as they are now. A row built from what it was built
    /// from stays the widget it was, saying what it says now: a press that
    /// began on its switch must still land when the daemon comes and goes.
    pub(crate) fn refresh(&self, ui: &Rc<ProcessingUi>) {
        let focused = self.focused_row();
        let mut old = std::mem::take(&mut *self.rows.borrow_mut());
        let notice = ui.newer_setups_notice();
        if let Some(add) = self.group.header_suffix() {
            add.set_visible(notice.is_none());
        }
        self.group.set_description(notice.as_deref());
        if notice.is_some() {
            for held in old.drain(..) {
                self.group.remove(&held.row);
            }
            return;
        }
        let (world, dictated) = (ui.world(), ui.dictated());
        if self.kind == Kind::File {
            self.group
                .set_description(Some(&files_note(&ui.processing())));
        }
        let mut kept: Vec<Held> = Vec::new();
        let mut intact = true;
        for graph in ui
            .processing()
            .graphs
            .iter()
            .filter(|g| g.kind == self.kind)
        {
            let lines = step_view::lines(graph, &dictated, &world);
            // Captions say how they are doing, not what their steps would do.
            let what = match self.kind {
                Kind::Captions => ui.captions_status(graph),
                Kind::Dictation | Kind::File => {
                    crate::processing_ui::summary(graph, &lines, &world, &dictated)
                }
            };
            let name = myna_control::graphs_view::name(graph);
            let key = format!("{}|{name}", graph.id);
            let held = self.place(&mut old, &mut kept, &mut intact, key, || {
                self.graph_row(ui, graph, &name)
            });
            held.row.set_subtitle(&what);
            describe(held.row.upcast_ref(), &what);
            if let Some(switch) = &held.switch {
                let on = crate::captions_live::enabled(&ui.settings).contains(&graph.id);
                if switch.is_active() != on {
                    switch.set_active(on);
                }
            }
            if self.kind == Kind::Captions
                && let Some(why) = ui.captions_save(graph)
            {
                let key = format!("refused|{why}");
                self.place(&mut old, &mut kept, &mut intact, key, || Held {
                    row: refused_save_row(&why),
                    key: String::new(),
                    switch: None,
                });
            }
        }
        if kept.is_empty() {
            self.place(&mut old, &mut kept, &mut intact, "none".into(), || Held {
                row: adw::ActionRow::builder()
                    .title(gettextrs::gettext("No setups yet"))
                    .build(),
                key: String::new(),
                switch: None,
            });
        }
        for held in old.drain(kept.len().min(old.len())..) {
            self.group.remove(&held.row);
        }
        if let Some(name) = focused
            && let Some(held) = kept.iter().find(|h| h.row.widget_name() == name)
        {
            held.row.grab_focus();
        }
        *self.rows.borrow_mut() = kept;
    }

    /// The row that opens `graph`'s editor, with its switch on a captions tab.
    fn graph_row(
        &self,
        ui: &Rc<ProcessingUi>,
        graph: &myna_graphs::graphs::Graph,
        name: &str,
    ) -> Held {
        let row = adw::ActionRow::builder()
            .title(name)
            .use_markup(false)
            .activatable(true)
            .name(&graph.id)
            .build();
        let switch =
            (self.kind == Kind::Captions).then(|| crate::captions_live::switch(ui, graph, name));
        if let Some(switch) = &switch {
            row.add_suffix(switch);
        }
        let arrow = crate::ui::chevron();
        arrow.set_accessible_role(gtk::AccessibleRole::Presentation);
        row.add_suffix(&arrow);
        row.connect_activated({
            let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    crate::graph_editor_ui::open(&ui, &id);
                }
            }
        });
        Held {
            row,
            key: String::new(),
            switch,
        }
    }

    /// The row for `key`: the one kept from before when it stands in this
    /// place and everything before it did, else one `build` makes, after
    /// which every row before the next that is kept is built again.
    fn place(
        &self,
        old: &mut Vec<Held>,
        kept: &mut Vec<Held>,
        intact: &mut bool,
        key: String,
        build: impl FnOnce() -> Held,
    ) -> Held {
        let at = kept.len();
        if *intact && let Some(held) = old.get(at).filter(|held| held.key == key) {
            kept.push(held.clone());
            return held.clone();
        }
        if *intact {
            *intact = false;
            for held in old.drain(at.min(old.len())..) {
                self.group.remove(&held.row);
            }
        }
        let mut held = build();
        held.key = key;
        self.group.add(&held.row);
        kept.push(held.clone());
        held
    }

    fn focused_row(&self) -> Option<String> {
        let root = self.group.root()?;
        let window = root.downcast_ref::<gtk::Window>()?;
        let focus = GtkWindowExt::focus(window)?;
        self.rows
            .borrow()
            .iter()
            .map(|held| &held.row)
            .find(|row| focus.is_ancestor(*row) || &focus == row.upcast_ref::<gtk::Widget>())
            .map(|row| row.widget_name().to_string())
            .filter(|name| !name.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed};
    use myna_graphs::graphs::{Graph, Graphs};
    use myna_graphs::graphs::{KEY_ENABLED_CAPTIONS, KEY_GRAPHS};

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
    fn newer_setups_hide_tab_edit_controls_until_a_supported_document_returns() {
        crate::ui::on_gtk_thread(|| {
            for kind in [Kind::Captions, Kind::File] {
                let (ui, nav) = tab_of(&with_kinds(), kind);
                ui.settings
                    .set_string(KEY_GRAPHS, r#"{"version":99}"#)
                    .unwrap();
                let mut widgets = Vec::new();
                all(nav.visible_page().unwrap().upcast_ref(), &mut widgets);
                let group = widgets
                    .iter()
                    .find_map(|w| {
                        w.downcast_ref::<adw::PreferencesGroup>()
                            .filter(|g| g.title() == "Setups")
                    })
                    .unwrap();
                assert!(
                    group
                        .description()
                        .unwrap()
                        .contains("newer version of Myna")
                );
                assert!(!group.header_suffix().unwrap().is_visible());
                ui.settings.reset(KEY_GRAPHS);
                assert!(group.header_suffix().unwrap().is_visible());
            }
        });
    }

    #[test]
    fn the_captions_tab_lists_caption_setups() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, nav) = tab_of(&with_kinds(), Kind::Captions);
            let shown = texts(&nav);
            assert!(shown.contains(&"Subs".to_owned()), "{shown:?}");
            assert!(!shown.contains(&"Files".to_owned()));
            assert!(!shown.contains(&"Clean and tidy".to_owned()));
            assert!(
                !shown.iter().any(|t| t.contains("not run yet")),
                "{shown:?}"
            );
            assert!(!shown.contains(&"Edit Setups".to_owned()));
        });
    }

    #[test]
    fn the_captions_tab_has_an_appearance_group_and_the_transcribe_tab_has_none() {
        crate::ui::on_gtk_thread(|| {
            for surface in [Surface::Shell, Surface::Window] {
                let (_ui, nav) = tab_on(surface);
                let shown = texts(&nav);
                for want in [
                    "Appearance",
                    "Font",
                    "Background Opacity",
                    "Background Tint",
                ] {
                    assert!(shown.contains(&want.to_owned()), "{want} in {shown:?}");
                }
            }
            let (_ui, nav) = tab_of(&with_kinds(), Kind::File);
            assert!(!texts(&nav).contains(&"Appearance".to_owned()));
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
            assert!(shown.contains(&"New caption setup".to_owned()));
        });
    }

    fn switches(nav: &adw::NavigationView) -> Vec<gtk::Switch> {
        let mut widgets = Vec::new();
        all(nav.visible_page().unwrap().upcast_ref(), &mut widgets);
        widgets
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Switch>().ok())
            .collect()
    }

    #[test]
    fn a_captions_row_has_a_switch_that_lists_only_its_id() {
        crate::ui::on_gtk_thread(|| {
            let mut graphs = with_kinds();
            graphs
                .graphs
                .iter_mut()
                .find(|g| g.id == "Subs")
                .unwrap()
                .source = myna_graphs::graphs::Source::App {
                name: "Firefox".into(),
            };
            let (ui, nav) = tab_of(&graphs, Kind::Captions);
            ui.settings
                .set_strv(KEY_ENABLED_CAPTIONS, ["other"].as_slice())
                .unwrap();
            let switch = switches(&nav).remove(0);
            assert!(switch.is_sensitive() && !switch.is_active());
            switch.set_active(true);
            assert_eq!(
                crate::captions_live::enabled(&ui.settings),
                ["other", "Subs"]
            );
            assert!(
                texts(&nav)
                    .iter()
                    .any(|t| t == "Starting…" || t.starts_with("On"))
            );
            switches(&nav).remove(0).set_active(false);
            assert_eq!(crate::captions_live::enabled(&ui.settings), ["other"]);
            assert!(texts(&nav).contains(&"Off".to_owned()));
        });
    }

    fn tab_on(surface: Surface) -> (Rc<ProcessingUi>, adw::NavigationView) {
        let (ui, _page) = installed(&with_kinds());
        let nav = adw::NavigationView::new();
        install_on(&ui, &nav, Kind::Captions, surface);
        (ui, nav)
    }

    fn buttons(nav: &adw::NavigationView) -> Vec<gtk::Button> {
        let mut widgets = Vec::new();
        all(nav.visible_page().unwrap().upcast_ref(), &mut widgets);
        widgets
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .collect()
    }

    #[test]
    fn no_desktop_has_a_button_to_show_captions() {
        crate::ui::on_gtk_thread(|| {
            for surface in [Surface::Shell, Surface::Window] {
                let (_ui, nav) = tab_on(surface);
                let shown = texts(&nav);
                assert!(!shown.contains(&"Caption Overlay".to_owned()), "{shown:?}");
                assert!(!shown.contains(&"Caption Window".to_owned()), "{shown:?}");
                assert!(
                    buttons(&nav)
                        .iter()
                        .all(|b| b.label().as_deref() != Some("Show Captions"))
                );
            }
        });
    }

    #[test]
    fn the_group_is_named_for_the_tab_and_has_no_microphone_banner() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, nav) = tab_on(Surface::Shell);
            let shown = texts(&nav);
            assert!(shown.contains(&"Captions".to_owned()), "{shown:?}");
            assert!(!shown.contains(&"Live Captions".to_owned()));
            assert!(!shown.iter().any(|t| t.contains("not a microphone yet")));
        });
    }

    #[test]
    fn the_row_follows_the_daemons_word() {
        use crate::captions_live::{Live, Standing};
        crate::ui::on_gtk_thread(|| {
            let mut graphs = with_kinds();
            graphs
                .graphs
                .iter_mut()
                .find(|g| g.id == "Subs")
                .unwrap()
                .source = myna_graphs::graphs::Source::App {
                name: "Firefox".into(),
            };
            let (ui, nav) = tab_of(&graphs, Kind::Captions);
            ui.settings
                .set_strv(KEY_ENABLED_CAPTIONS, ["Subs"].as_slice())
                .unwrap();
            ui.set_live(Some(vec![Live {
                id: "Subs".into(),
                status: Standing::Listening,
                message: String::new(),
                save: String::new(),
            }]));
            assert!(texts(&nav).contains(&"Listening to Firefox".to_owned()));
            ui.set_live(None);
            assert!(!texts(&nav).iter().any(|t| t.contains("Listening")));
        });
    }

    const REFUSED: &str =
        "Not saved: caps.txt was moved or deleted. Choose a file again in this setup";

    #[test]
    fn the_captions_tab_shows_the_refusal_the_daemon_reports() {
        use crate::captions_live::{Live, Standing};
        crate::ui::on_gtk_thread(|| {
            let (ui, nav) = tab_of(&with_kinds(), Kind::Captions);
            ui.set_live(Some(vec![Live {
                id: "Subs".into(),
                status: Standing::Listening,
                message: String::new(),
                save: REFUSED.into(),
            }]));
            assert!(texts(&nav).contains(&REFUSED.to_owned()));
            ui.set_live(Some(vec![Live {
                id: "Subs".into(),
                status: Standing::Listening,
                message: String::new(),
                save: String::new(),
            }]));
            assert!(!texts(&nav).contains(&REFUSED.to_owned()));
        });
    }
}
