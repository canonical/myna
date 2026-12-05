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

use myna_core::graphs::Kind;
use myna_platform::captions::Surface;

use crate::processing_ui::{describe, ProcessingUi};
use crate::step_view;

/// A tab's list of its kind's setups, refilled whenever the store changes.
pub struct Tab {
    kind: Kind,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
}

/// Fill `nav` with the tab of `kind`'s setups, which `ui` keeps current.
/// `indicator_waits` says the shell's extension starts only at the next login.
pub fn install(
    ui: &Rc<ProcessingUi>,
    nav: &adw::NavigationView,
    kind: Kind,
    indicator_waits: bool,
) {
    let surface = crate::platform::Platform::current()
        .profile()
        .captions_surface();
    install_on(ui, nav, kind, surface, indicator_waits);
}

/// [`install`] for captions drawn on `surface`.
pub fn install_on(
    ui: &Rc<ProcessingUi>,
    nav: &adw::NavigationView,
    kind: Kind,
    surface: Surface,
    indicator_waits: bool,
) {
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
                    .title(gettextrs::gettext(
                        "Captions follow an app or what your computer plays, not a microphone yet",
                    ))
                    .title_lines(0)
                    .build(),
            );
            for row in show_row(ui, surface, indicator_waits) {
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
        && crate::captions_live::draws_in_shell(surface, &ui.settings)
        && crate::captions_live::can_announce(&ui.settings)
    {
        page.add(&announce_group(ui));
    }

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

/// The row whose button shows the captions: the shell's overlay, or the
/// caption window where the shell draws none.
fn show_row(ui: &Rc<ProcessingUi>, surface: Surface, waits: bool) -> Vec<adw::ActionRow> {
    let in_shell = crate::captions_live::draws_in_shell(surface, &ui.settings);
    let large =
        gtk::Settings::default().is_some_and(|s| crate::graphs_view::large_text(s.gtk_xft_dpi()));
    // The overlay is the extension's: until the right copy runs, pressing
    // the button would only set a key nothing reads.
    let waits = waits && in_shell;
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext(if in_shell {
            "Caption Overlay"
        } else {
            "Caption Window"
        }))
        .subtitle(if waits {
            gettextrs::gettext("Log out and back in to finish setting up captions")
        } else {
            gettextrs::gettext("Shows the words of the setups that are on")
        })
        .subtitle_lines(0)
        .build();
    let button = gtk::Button::builder()
        .label(crate::captions_live::button_label(
            crate::captions_live::shown(&ui.settings),
        ))
        .valign(gtk::Align::Center)
        .sensitive(!waits)
        .build();
    if large {
        wrap_label(&button);
    }
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            let Some(ui) = ui.upgrade() else { return };
            let launcher = crate::captions_live::GioLauncher;
            if let Err(why) = crate::captions_live::press(surface, &ui.settings, &launcher) {
                ui.toast(adw::Toast::new(&why));
            }
        }
    });
    if in_shell {
        ui.settings
            .connect_changed(Some(myna_core::graphs::KEY_CAPTIONS_SHOWN), {
                let button = button.downgrade();
                move |settings, _| {
                    if let Some(button) = button.upgrade() {
                        button.set_label(&crate::captions_live::button_label(
                            crate::captions_live::shown(settings),
                        ));
                        if large {
                            wrap_label(&button);
                        }
                    }
                }
            });
    }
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

/// What a captions setup says when its File output is refused: the
/// daemon's reason, and Allow Access to the folder, as Transcribe offers it,
/// while snapd shows the plug that grants it unconnected.
fn refused_save_rows(
    why: &str,
    access: Rc<dyn crate::adapters::snapd_client::DictationsAccess>,
) -> Vec<adw::ActionRow> {
    let large =
        gtk::Settings::default().is_some_and(|s| crate::graphs_view::large_text(s.gtk_xft_dpi()));
    let row = adw::ActionRow::builder()
        .title(why)
        .title_lines(0)
        .use_markup(false)
        .css_classes(["refused-save"])
        .build();
    let button = gtk::Button::builder()
        .label(
            gettextrs::gettext("Allow Access to {folder}")
                .replace("{folder}", myna_core::graphs::OUTPUT_DIR),
        )
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action"])
        .visible(false)
        .build();
    if large {
        wrap_label(&button);
    }
    gtk::glib::spawn_future_local({
        let (row, button) = (row.clone(), button.clone());
        async move {
            let said = gettextrs::gettext(
                "Myna can now save in {folder}. Captions save from their next words.",
            )
            .replace("{folder}", myna_core::graphs::OUTPUT_DIR);
            crate::transcribe_ui::offer_access_saying(access, &button, said, move |text| {
                row.set_title(text);
            })
            .await;
        }
    });
    if !large {
        row.add_suffix(&button);
        return vec![row];
    }
    button.set_hexpand(true);
    let below = adw::ActionRow::new();
    below.add_suffix(&button);
    below.set_visible(false);
    button.connect_visible_notify({
        let below = below.clone();
        move |button| below.set_visible(button.is_visible())
    });
    vec![row, below]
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
        .bind(myna_core::graphs::KEY_CAPTIONS_ANNOUNCE, &row, "active")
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
            // Captions say how they are doing, not what their steps would do.
            let what = match self.kind {
                Kind::Captions => ui.captions_status(graph),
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
                let access = Rc::new(crate::adapters::snapd_client::UnixSocketSnapdClient::new());
                for row in refused_save_rows(&why, access) {
                    self.group.add(&row);
                    rows.push(row);
                }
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
    use crate::processing_ui::tests::{all, installed, NarrowWindow};
    use myna_core::graphs::{Graph, Graphs};

    fn tab_of(graphs: &Graphs, kind: Kind) -> (Rc<ProcessingUi>, adw::NavigationView) {
        let (ui, _page) = installed(graphs);
        let nav = adw::NavigationView::new();
        install(&ui, &nav, kind, false);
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

    const BANNER: &str = "Captions follow an app or what your computer plays, not a microphone yet";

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
    fn the_captions_tab_lists_caption_setups_and_says_what_they_listen_to() {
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
            assert!(shown.contains(&BANNER.to_owned()), "{shown:?}");
            assert!(shown.contains(&"Show Captions".to_owned()), "{shown:?}");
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
                .source = myna_core::graphs::Source::App {
                name: "Firefox".into(),
            };
            let (ui, nav) = tab_of(&graphs, Kind::Captions);
            ui.settings
                .set_strv(
                    myna_core::graphs::KEY_ENABLED_CAPTIONS,
                    ["other"].as_slice(),
                )
                .unwrap();
            let switch = switches(&nav).remove(0);
            assert!(switch.is_sensitive() && !switch.is_active());
            switch.set_active(true);
            assert_eq!(
                crate::captions_live::enabled(&ui.settings),
                ["other", "Subs"]
            );
            assert!(texts(&nav)
                .iter()
                .any(|t| t == "Starting…" || t.starts_with("On")));
            switches(&nav).remove(0).set_active(false);
            assert_eq!(crate::captions_live::enabled(&ui.settings), ["other"]);
            assert!(texts(&nav).contains(&"Off".to_owned()));
        });
    }

    #[test]
    fn a_microphone_captions_row_has_an_insensitive_switch_and_says_why() {
        crate::ui::on_gtk_thread(|| {
            let (ui, nav) = tab_of(&with_kinds(), Kind::Captions);
            let switch = switches(&nav).remove(0);
            assert!(!switch.is_sensitive() && !switch.is_active());
            assert_eq!(
                switch.tooltip_text().as_deref(),
                Some("Captions do not listen to a microphone yet")
            );
            assert!(texts(&nav).contains(&"Captions do not listen to a microphone yet".to_owned()));
            assert!(crate::captions_live::enabled(&ui.settings).is_empty());
        });
    }

    fn tab_on(surface: Surface) -> (Rc<ProcessingUi>, adw::NavigationView) {
        let (ui, _page) = installed(&with_kinds());
        let nav = adw::NavigationView::new();
        install_on(&ui, &nav, Kind::Captions, surface, false);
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
    fn on_the_shell_the_button_flips_the_overlay_and_reads_hide_while_shown() {
        crate::ui::on_gtk_thread(|| {
            let (ui, nav) = tab_on(Surface::Shell);
            assert!(texts(&nav).contains(&"Caption Overlay".to_owned()));
            let button = buttons(&nav)
                .into_iter()
                .find(|b| b.label().as_deref() == Some("Show Captions"))
                .expect("a Show Captions button");
            button.emit_clicked();
            assert!(crate::captions_live::shown(&ui.settings));
            assert_eq!(button.label().as_deref(), Some("Hide captions"));
            button.emit_clicked();
            assert!(!crate::captions_live::shown(&ui.settings));
            assert_eq!(button.label().as_deref(), Some("Show Captions"));
        });
    }

    #[test]
    fn the_overlay_cannot_be_shown_while_its_extension_waits_for_a_login() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) = installed(&with_kinds());
            let nav = adw::NavigationView::new();
            install_on(&ui, &nav, Kind::Captions, Surface::Shell, true);
            let button = buttons(&nav)
                .into_iter()
                .find(|b| b.label().as_deref() == Some("Show Captions"))
                .expect("a Show Captions button");
            assert!(!button.is_sensitive());
            assert!(texts(&nav)
                .contains(&"Log out and back in to finish setting up captions".to_owned()));
            // A window is no extension's: nothing waits there.
            let nav = adw::NavigationView::new();
            install_on(&ui, &nav, Kind::Captions, Surface::Window, true);
            assert!(buttons(&nav)
                .into_iter()
                .find(|b| b.label().as_deref() == Some("Show Captions"))
                .is_some_and(|b| b.is_sensitive()));
        });
    }

    #[test]
    fn show_captions_stays_on_one_line_unless_text_is_large() {
        crate::ui::on_gtk_thread(|| {
            let settings = gtk::Settings::default().unwrap();
            let dpi = settings.gtk_xft_dpi();
            let wraps = || {
                let (_ui, nav) = tab_on(Surface::Shell);
                let button = buttons(&nav)
                    .into_iter()
                    .find(|b| b.label().as_deref() == Some("Show Captions"))
                    .expect("a Show Captions button");
                button.child().and_downcast::<gtk::Label>().unwrap().wraps()
            };
            settings.set_gtk_xft_dpi(96 * 1024);
            assert!(!wraps());
            settings.set_gtk_xft_dpi(192 * 1024);
            assert!(wraps());
            settings.set_gtk_xft_dpi(dpi);
        });
    }

    #[test]
    fn show_captions_takes_a_row_below_its_words_only_at_large_text() {
        crate::ui::on_gtk_thread(|| {
            let row_title = |large: bool| {
                let _window = large.then(NarrowWindow::large_text);
                let (_ui, nav) = tab_on(Surface::Shell);
                let button = buttons(&nav)
                    .into_iter()
                    .find(|b| b.label().as_deref() == Some("Show Captions"))
                    .expect("a Show Captions button");
                let row = button.ancestor(adw::ActionRow::static_type());
                row.and_downcast::<adw::ActionRow>().unwrap().title()
            };
            assert_eq!(row_title(false), "Caption Overlay");
            assert_eq!(row_title(true), "");
        });
    }

    #[test]
    fn the_announce_switch_is_on_the_shell_only_and_off_until_flipped() {
        crate::ui::on_gtk_thread(|| {
            let (ui, nav) = tab_on(Surface::Shell);
            assert!(texts(&nav).contains(&"Announce finished sentences".to_owned()));
            assert!(!ui
                .settings
                .boolean(myna_core::graphs::KEY_CAPTIONS_ANNOUNCE));
            let mut widgets = Vec::new();
            all(nav.visible_page().unwrap().upcast_ref(), &mut widgets);
            let row = widgets
                .into_iter()
                .find_map(|w| w.downcast::<adw::SwitchRow>().ok())
                .expect("the announce row");
            row.set_active(true);
            assert!(ui
                .settings
                .boolean(myna_core::graphs::KEY_CAPTIONS_ANNOUNCE));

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
                .source = myna_core::graphs::Source::App {
                name: "Firefox".into(),
            };
            let (ui, nav) = tab_of(&graphs, Kind::Captions);
            ui.settings
                .set_strv(myna_core::graphs::KEY_ENABLED_CAPTIONS, ["Subs"].as_slice())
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

    struct Plug {
        connected: std::cell::Cell<bool>,
        grants: std::cell::Cell<u32>,
    }

    #[async_trait::async_trait(?Send)]
    impl crate::adapters::snapd_client::DictationsAccess for Plug {
        async fn granted(
            &self,
            _: crate::command::CancellationToken,
        ) -> Result<bool, crate::adapters::snapd_client::SnapdError> {
            Ok(self.connected.get())
        }

        async fn grant(
            &self,
            _: crate::command::CancellationToken,
        ) -> Result<(), crate::adapters::snapd_client::SnapdError> {
            self.grants.set(self.grants.get() + 1);
            self.connected.set(true);
            Ok(())
        }
    }

    fn settle(done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !done() && std::time::Instant::now() < deadline {
            gtk::glib::MainContext::default().iteration(false);
        }
    }

    const REFUSED: &str = "Not saved: Myna is not allowed to use the folder Documents/Myna";

    #[test]
    fn a_refused_file_output_says_so_on_the_setup_and_offers_the_grant() {
        crate::ui::on_gtk_thread(|| {
            let plug = Rc::new(Plug {
                connected: false.into(),
                grants: 0.into(),
            });
            let rows = refused_save_rows(REFUSED, plug.clone());
            let mut widgets = Vec::new();
            all(rows[0].upcast_ref(), &mut widgets);
            let button = widgets
                .iter()
                .find_map(|w| w.downcast_ref::<gtk::Button>().cloned())
                .expect("a button");
            assert_eq!(rows[0].title(), REFUSED);
            settle(|| button.is_visible());
            assert!(button.is_visible(), "the grant is offered");
            assert_eq!(
                button.label().as_deref(),
                Some("Allow Access to Documents/Myna")
            );
            button.emit_clicked();
            settle(|| plug.grants.get() > 0 && !button.is_visible());
            assert_eq!(plug.grants.get(), 1);
            assert!(!button.is_visible());
            assert!(rows[0].title().starts_with("Myna can now save in"));
        });
    }

    #[test]
    fn a_connected_plug_offers_no_grant() {
        crate::ui::on_gtk_thread(|| {
            let plug = Rc::new(Plug {
                connected: true.into(),
                grants: 0.into(),
            });
            let rows = refused_save_rows(REFUSED, plug);
            for _ in 0..50 {
                gtk::glib::MainContext::default().iteration(false);
            }
            let mut widgets = Vec::new();
            all(rows[0].upcast_ref(), &mut widgets);
            assert!(widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Button>())
                .all(|b| !b.is_visible()));
        });
    }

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
