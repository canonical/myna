//! The Captions and Transcribe tabs: what each is for, the setups of its
//! kind and the way to edit only those (`graphs_ui::open` with the kind).
//! Captions say what they listen to, switch on per setup and open the
//! caption window; Transcribe says how to hand it a file and has a button
//! for it.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_graphs::graphs::{KEY_ENABLED_CAPTIONS, KEY_GRAPHS, Kind};
use myna_platform::captions::Surface;

use crate::processing_ui::{ProcessingUi, describe};
use crate::step_view;

/// A tab's list of its kind's setups, refilled whenever the store changes.
pub(crate) struct Tab {
    kind: Kind,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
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
            for row in show_row(ui, surface) {
                intro.add(&row);
            }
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
    if kind != Kind::Dictation {
        group.set_header_suffix(Some(&crate::add_setup_ui::button(ui, kind)));
    }
    page.add(&group);
    let tab = Rc::new(Tab {
        kind,
        group,
        rows: RefCell::default(),
    });

    let edit = adw::PreferencesGroup::new();
    edit.add(&edit_row(ui, kind));
    page.add(&edit);
    if kind == Kind::Captions {
        if let Some(appearance) = crate::captions_look_ui::group(ui, surface) {
            page.add(&appearance);
        }
    }
    if kind == Kind::Captions
        && surface == Surface::Shell
        && crate::captions_live::can_announce(&ui.settings)
    {
        page.add(&announce_group(ui));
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
    match crate::transcribe::setup_for(graphs) {
        // TRANSLATORS: {setup} is a setup's name, such as "Meeting recordings".
        Some(graph) => gettextrs::gettext("A file given on this tab runs through {setup}.")
            .replace("{setup}", &crate::graphs_view::name(graph)),
        None => gettextrs::gettext("There is no setup to run a file through."),
    }
}

/// Whether a captions setup that is stored is switched on.
fn any_captions_on(ui: &ProcessingUi) -> bool {
    let on = crate::captions_live::enabled(&ui.settings);
    ui.processing()
        .graphs
        .iter()
        .any(|g| g.kind == Kind::Captions && on.contains(&g.id))
}

/// The row whose button opens the caption window, where the shell draws no
/// overlay. On the shell the overlay shows itself while a setup's source
/// plays, so there is nothing to press.
fn show_row(ui: &Rc<ProcessingUi>, surface: Surface) -> Vec<adw::ActionRow> {
    if surface == Surface::Shell {
        return Vec::new();
    }
    let large =
        gtk::Settings::default().is_some_and(|s| crate::graphs_view::large_text(s.gtk_xft_dpi()));
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Caption Window"))
        .subtitle_lines(0)
        .build();
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Show Captions"))
        .valign(gtk::Align::Center)
        .build();
    if large {
        wrap_label(&button);
    }
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            let Some(ui) = ui.upgrade() else { return };
            let launcher = crate::captions_live::GioLauncher;
            if let Err(why) = crate::captions_live::show(&launcher) {
                ui.toast(adw::Toast::new(&why));
            }
        }
    });
    // The window shows the words of the setups that are on: with none on it
    // would open empty, so the row says what to do instead.
    let update = {
        let (ui, row, button) = (Rc::downgrade(ui), row.downgrade(), button.downgrade());
        move || {
            let (Some(ui), Some(row), Some(button)) =
                (ui.upgrade(), row.upgrade(), button.upgrade())
            else {
                return;
            };
            let any_on = any_captions_on(&ui);
            button.set_sensitive(any_on);
            row.set_subtitle(&if any_on {
                gettextrs::gettext("Shows the words of the setups that are on")
            } else {
                gettextrs::gettext("Turn on a setup below to show its words")
            });
        }
    };
    update();
    let changed = ui.settings.connect_changed(None, {
        let update = update.clone();
        move |_, key| {
            if [KEY_ENABLED_CAPTIONS, KEY_GRAPHS].contains(&key) {
                update();
            }
        }
    });
    let changed = RefCell::new(Some(changed));
    row.connect_destroy({
        let settings = ui.settings.clone();
        move |_| {
            if let Some(id) = changed.take() {
                settings.disconnect(id);
            }
        }
    });
    // Beside the words, the button and the shortest word of its title
    // are wider than a narrow window at large text: it takes a row below.
    if !large {
        row.add_suffix(&button);
        row.set_activatable_widget(Some(&button));
        return vec![row];
    }
    button.set_hexpand(true);
    let below = adw::ActionRow::new();
    below.add_suffix(&button);
    below.set_activatable_widget(Some(&button));
    vec![row, below]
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

/// The switch that has a screen reader say each finished sentence, on the
/// shell that draws the captions.
fn announce_group(ui: &Rc<ProcessingUi>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let row = adw::SwitchRow::builder()
        .title(gettextrs::gettext("Announce finished sentences"))
        .subtitle(gettextrs::gettext(
            "A screen reader says each sentence once it ends. Off by default, as it talks over what is playing",
        ))
        .build();
    ui.settings
        .bind(myna_graphs::graphs::KEY_CAPTIONS_ANNOUNCE, &row, "active")
        .build();
    group.add(&row);
    group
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
            Kind::Dictation | Kind::File => {
                gettextrs::gettext("Choose what a file goes through and where the text is saved")
            }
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
            // Captions say how they are doing, not what their steps would do.
            let what = match self.kind {
                Kind::Captions => ui.captions_status(graph),
                Kind::Dictation | Kind::File => {
                    crate::processing_ui::summary(graph, &lines, &world, &dictated)
                }
            };
            let name = crate::graphs_view::name(graph);
            let row = adw::ActionRow::builder()
                .title(&name)
                .subtitle(&what)
                .use_markup(false)
                .activatable(true)
                .name(&graph.id)
                .build();
            if self.kind == Kind::Captions {
                row.add_suffix(&crate::captions_live::switch(ui, graph, &name));
            }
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
            if let Some(why) = ui
                .captions_save(graph)
                .filter(|_| self.kind == Kind::Captions)
            {
                let row = refused_save_row(&why);
                self.group.add(&row);
                rows.push(row);
            }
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
        let focus = GtkWindowExt::focus(window)?;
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
    use crate::processing_ui::tests::{NarrowWindow, all, installed};
    use myna_graphs::graphs::{Graph, Graphs};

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
            assert!(shown.contains(&"Edit Setups".to_owned()));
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
    fn the_shell_has_no_overlay_button_and_a_window_has_its_launcher() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, nav) = tab_on(Surface::Shell);
            let shown = texts(&nav);
            assert!(!shown.contains(&"Caption Overlay".to_owned()), "{shown:?}");
            assert!(
                buttons(&nav)
                    .iter()
                    .all(|b| b.label().as_deref() != Some("Show Captions"))
            );
            assert!(!shown.contains(&"Hide captions".to_owned()));
            let (_ui, nav) = tab_on(Surface::Window);
            assert!(texts(&nav).contains(&"Caption Window".to_owned()));
            assert!(
                buttons(&nav)
                    .iter()
                    .any(|b| b.label().as_deref() == Some("Show Captions"))
            );
        });
    }

    #[test]
    fn the_caption_window_button_waits_for_a_setup_that_is_on_and_says_so() {
        crate::ui::on_gtk_thread(|| {
            let (ui, nav) = tab_on(Surface::Window);
            let show = || {
                buttons(&nav)
                    .into_iter()
                    .find(|b| b.label().as_deref() == Some("Show Captions"))
                    .expect("a Show Captions button")
            };
            ui.settings
                .set_strv(KEY_ENABLED_CAPTIONS, Vec::<&str>::new().as_slice())
                .unwrap();
            assert!(!show().is_sensitive());
            assert!(texts(&nav).contains(&"Turn on a setup below to show its words".to_owned()));
            let id = ui
                .processing()
                .graphs
                .iter()
                .find(|g| g.kind == Kind::Captions)
                .expect("a captions setup")
                .id
                .clone();
            ui.settings
                .set_strv(KEY_ENABLED_CAPTIONS, [id.as_str()].as_slice())
                .unwrap();
            assert!(show().is_sensitive());
            assert!(texts(&nav).contains(&"Shows the words of the setups that are on".to_owned()));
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
    fn the_caption_window_button_takes_a_row_below_its_words_only_at_large_text() {
        crate::ui::on_gtk_thread(|| {
            let row_title = |large: bool| {
                let _window = large.then(NarrowWindow::large_text);
                let (_ui, nav) = tab_on(Surface::Window);
                let button = buttons(&nav)
                    .into_iter()
                    .find(|b| b.label().as_deref() == Some("Show Captions"))
                    .expect("a Show Captions button");
                let row = button.ancestor(adw::ActionRow::static_type());
                row.and_downcast::<adw::ActionRow>().unwrap().title()
            };
            assert_eq!(row_title(false), "Caption Window");
            assert_eq!(row_title(true), "");
        });
    }

    #[test]
    fn show_captions_keeps_its_words_on_one_line_unless_text_is_large() {
        crate::ui::on_gtk_thread(|| {
            let wraps = |large: bool| {
                let _window = large.then(NarrowWindow::large_text);
                let (_ui, nav) = tab_on(Surface::Window);
                let button = buttons(&nav)
                    .into_iter()
                    .find(|b| b.label().as_deref() == Some("Show Captions"))
                    .expect("a Show Captions button");
                button.child().and_downcast::<gtk::Label>().unwrap().wraps()
            };
            assert!(!wraps(false));
            assert!(wraps(true));
        });
    }

    #[test]
    fn the_announce_switch_is_on_the_shell_only_and_off_until_flipped() {
        crate::ui::on_gtk_thread(|| {
            let (ui, nav) = tab_on(Surface::Shell);
            assert!(texts(&nav).contains(&"Announce finished sentences".to_owned()));
            assert!(
                !ui.settings
                    .boolean(myna_graphs::graphs::KEY_CAPTIONS_ANNOUNCE)
            );
            let mut widgets = Vec::new();
            all(nav.visible_page().unwrap().upcast_ref(), &mut widgets);
            let row = widgets
                .into_iter()
                .find_map(|w| w.downcast::<adw::SwitchRow>().ok())
                .expect("the announce row");
            row.set_active(true);
            assert!(
                ui.settings
                    .boolean(myna_graphs::graphs::KEY_CAPTIONS_ANNOUNCE)
            );

            let (_ui, window) = tab_on(Surface::Window);
            assert!(texts(&window).contains(&"Caption Window".to_owned()));
            assert!(!texts(&window).contains(&"Announce finished sentences".to_owned()));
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

    const REFUSED: &str = "Not saved: Myna cannot reach caps.txt. Choose the file again";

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
