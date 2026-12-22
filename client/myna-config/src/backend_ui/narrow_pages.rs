//! Every page a person can open, in a 360 px window at 200% text: none may
//! need more width, cut a word off or break one.

use super::tests::*;
use super::*;
use crate::graph_editor_ui::tests::{open_new, pushed, tab, whole};
use crate::processing_ui::tests::{NARROW, NarrowWindow, installed, schema_source, settle};
use myna_control::onboarding::Waiting;
use myna_graphs::graphs::{Graphs, Kind};

/// A page, what keeps it alive, and the widget to measure.
type Page = (Box<dyn std::any::Any>, gtk::Widget, gtk::Widget);
type PageBuild = Box<dyn Fn() -> Page>;

fn plain(widget: impl IsA<gtk::Widget>) -> Page {
    let widget: gtk::Widget = widget.upcast();
    (Box::new(()), widget.clone(), widget)
}

/// The Dictation tab as the app builds it: the settings, then the setups
/// and Past Dictations that join its page. Returns what keeps it alive.
#[cfg(test)]
fn dictation_in(nav: &adw::NavigationView) -> Box<dyn std::any::Any> {
    let backend = gio::functions::memory_settings_backend_new();
    let settings = myna_control::adapters::client_settings::GioClientSettings::open_with_backend(
        &schema_source(),
        &backend,
    )
    .unwrap();
    let store = settings.gio().clone();
    myna_settings::graphs::write(&Graphs::shipped(), &store).unwrap();
    let controller = myna_control::myna_settings::MynaSettingsController::load(Rc::new(settings));
    let writer = myna_control::myna_settings::PersistenceWriter::spawn(
        myna_control::adapters::client_settings::GioClientSettings::open,
    );
    let overlay = adw::ToastOverlay::new();
    let page = crate::app::build_myna_page(controller, writer, &overlay, &spoken_language_group());
    nav.replace(std::slice::from_ref(&page));
    let general = page.downcast::<ui::MynaPage>().unwrap();
    let processing = crate::processing_ui::ProcessingUi::install(
        nav,
        &general.preferences_page(),
        &overlay,
        store,
    );
    crate::past_dictations_ui::install(&processing, &general.preferences_page());
    Box::new((overlay, processing))
}

fn dictation_tab() -> Page {
    let nav = adw::NavigationView::new();
    let alive = dictation_in(&nav);
    (alive, nav.clone().upcast(), nav.upcast())
}

fn kind_tab(kind: Kind) -> Page {
    let (ui, nav) = tab(kind);
    (Box::new(ui), nav.clone(), nav)
}

fn setup_editor(kind: Kind) -> Page {
    let (ui, place, measured) = pushed(kind);
    (Box::new(ui), place, measured)
}

/// The editor of a ready-made setup, as a person opens it from the list.
fn preset_editor(id: &str) -> Page {
    let (ui, _page) = installed(&Graphs::shipped());
    crate::graph_editor_ui::open(&ui, id);
    settle();
    let page = ui.editor().expect("the setup's editor").page.clone();
    let nav = ui.nav().upcast();
    (Box::new(ui), nav, page.upcast())
}

/// The editor of a setup that also saves to a file some folders down.
fn file_output_editor() -> Page {
    use myna_graphs::graphs::{DEFAULT_PRESET, Output, Sink};
    let mut graphs = Graphs::shipped();
    let graph = graphs.graph_mut(DEFAULT_PRESET).expect("the preset");
    graph.outputs.push(Output {
        sink: Sink::File {
            path: "/srv/shared/Projects/Interviews/2026/dictations.txt".into(),
            grant: None,
        },
        steps: Vec::new(),
    });
    let (ui, _page) = installed(&graphs);
    crate::graph_editor_ui::open(&ui, DEFAULT_PRESET);
    settle();
    let page = ui.editor().expect("the setup's editor").page.clone();
    let nav = ui.nav().upcast();
    (Box::new(ui), nav, page.upcast())
}

/// A page the setups list pushes: step settings, Plugins.
fn pushed_over_setups(push: impl FnOnce(&Rc<crate::processing_ui::ProcessingUi>)) -> Page {
    let (ui, _page) = installed(&Graphs::shipped());
    push(&ui);
    settle();
    let nav = ui.nav();
    let page = nav.visible_page().expect("the pushed page");
    assert!(!page.title().is_empty(), "a page was pushed");
    (Box::new(ui), nav.upcast(), page.upcast())
}

fn diagnostics() -> Page {
    let TestUi { ui, .. } = test_ui(discovered(PARAKEET_CONNECTED_WHISPER_INSTALLED));
    ui::register_resources();
    let page = ui.build_diagnostics_page();
    let nav = adw::NavigationView::new();
    nav.add(&page);
    (Box::new(ui), nav.clone().upcast(), nav.upcast())
}

fn speech_models() -> Page {
    let ui = catalog::tests::general_ui(PARAKEET_CONNECTED_WHISPER_INSTALLED);
    let list = catalog::tests::open_speech(&ui);
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    group.add(&list);
    page.add(&group);
    (Box::new(ui), page.clone().upcast(), page.upcast())
}

fn onboarding(step: &'static str) -> Page {
    ui::register_resources();
    let content: gtk::Widget = match step {
        "welcome" => ui::OnboardingWelcome::new().upcast(),
        "components" => {
            let page = ui::OnboardingComponents::new();
            page.show_status(ui::ComponentsStatus::Installing(
                "Installing the Parakeet speech model, 41 MB of 650 MB",
                0.3,
            ));
            page.upcast()
        }
        _ => ui::OnboardingShortcut::new().upcast(),
    };
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    toolbar.set_content(Some(&content));
    plain(toolbar)
}

/// Every page a person can open.
fn every_page() -> Vec<(&'static str, PageBuild)> {
    vec![
        ("Dictation tab", Box::new(dictation_tab)),
        ("Captions tab", Box::new(|| kind_tab(Kind::Captions))),
        ("Transcribe tab", Box::new(|| kind_tab(Kind::File))),
        ("Diagnostics tab", Box::new(diagnostics)),
        (
            "Step settings",
            Box::new(|| {
                let (ui, page, settings) = crate::step_options_ui::tests::demo_page();
                (
                    Box::new((Rc::clone(&ui), settings)),
                    ui.nav().upcast(),
                    page.upcast(),
                )
            }),
        ),
        (
            "Plugins",
            Box::new(|| pushed_over_setups(|ui| crate::plugins_ui::open(ui, None))),
        ),
        ("Speech Models", Box::new(speech_models)),
        (
            "Dictation setup",
            Box::new(|| setup_editor(Kind::Dictation)),
        ),
        ("Captions setup", Box::new(|| setup_editor(Kind::Captions))),
        ("Transcribe setup", Box::new(|| setup_editor(Kind::File))),
        (
            "Nothing setup",
            Box::new(|| preset_editor(myna_graphs::graphs::DEFAULT_PRESET)),
        ),
        ("File output setup", Box::new(file_output_editor)),
        (
            "Clean and tidy setup",
            Box::new(|| preset_editor("clean-and-tidy")),
        ),
        (
            "Translate setup",
            Box::new(|| preset_editor("another-language")),
        ),
        (
            "Interpreter setup",
            Box::new(|| preset_editor("interpreter")),
        ),
        (
            "Caption Setups",
            Box::new(|| {
                let (ui, place, measured) = whole(Kind::Captions, |_| {
                    let (ui, page) = installed(&Graphs::shipped());
                    (ui, page.upcast())
                });
                (Box::new(ui), place, measured)
            }),
        ),
        ("Onboarding welcome", Box::new(|| onboarding("welcome"))),
        (
            "Onboarding components",
            Box::new(|| onboarding("components")),
        ),
        ("Onboarding shortcut", Box::new(|| onboarding("shortcut"))),
    ]
}

#[test]
fn every_page_keeps_its_words_whole_in_a_narrow_window_at_large_text() {
    on_gtk_thread(|| {
        let pages = every_page();
        let mut found = Vec::new();
        for (name, build) in &pages {
            let window = NarrowWindow::large_text();
            let (_alive, place, measured) = build();
            found.extend(window.problems(name, &place, &measured));
        }
        let _ = (NARROW, open_new);
        assert!(found.is_empty(), "{found:#?}");
    });
}

/// Model Settings, read as the model reports it.
fn model_settings() -> Page {
    let (ui, machine, window) = apply::snap_tests::applying_ui();
    let page = ui.backend_slot.child().expect("Model Settings' page");
    ui.backend_slot.set_child(gtk::Widget::NONE);
    (
        Box::new((Rc::clone(&ui), machine, window)),
        page.clone(),
        page,
    )
}

/// What a runtime may offer changes pages, never their fit: each of the
/// pages it touches, in a 360 px window at 200% text, under both profiles.
#[test]
fn both_capability_profiles_keep_their_pages_whole_in_a_narrow_window() {
    on_gtk_thread(|| {
        let profiles = [
            ("snap", myna_control::runtime::RuntimeCapabilities::ALL),
            (
                "native",
                myna_control::runtime::RuntimeCapabilities::READ_ONLY,
            ),
        ];
        let mut found = Vec::new();
        for (profile, capabilities) in profiles {
            let _profile = ui::capabilities::scoped(capabilities);
            let pages: Vec<(&str, PageBuild)> = vec![
                ("Model Settings", Box::new(model_settings)),
                ("Speech Models", Box::new(speech_models)),
                ("Diagnostics tab", Box::new(diagnostics)),
                (
                    "Plugins",
                    Box::new(|| pushed_over_setups(|ui| crate::plugins_ui::open(ui, None))),
                ),
                ("Dictation tab", Box::new(dictation_tab)),
            ];
            for (name, build) in &pages {
                let window = NarrowWindow::large_text();
                let (_alive, place, measured) = build();
                found.extend(window.problems(&format!("{name} ({profile})"), &place, &measured));
            }
        }
        assert!(found.is_empty(), "{found:#?}");
    });
}

/// Settings' own window, whose tab bar and banners libadwaita draws.
#[test]
fn the_window_and_its_tabs_keep_their_words_whole_at_large_text() {
    on_gtk_thread(|| {
        let _text = NarrowWindow::large_text();
        ui::register_resources();
        let app = adw::Application::builder()
            .application_id("com.canonical.Myna.ConfigTest")
            .build();
        let window = ui::MainWindow::new(&app);
        window.set_default_size(NARROW, 640);
        let _alive = dictation_in(&window.general_nav());
        let banner = window.relogin_banner();
        let waits = [(true, false), (false, true), (true, true)]
            .map(|(typing, indicator)| Waiting { typing, indicator }.headline());
        banner.set_revealed(true);
        window.present();
        wait_for_rows(&window);
        let mut found = ui::narrow::audit::broken_words(window.upcast_ref());
        for title in &waits {
            banner.set_title(title);
            crate::processing_ui::tests::settle_layout(&window);
            let needs = crate::processing_ui::tests::min_width(&window.overlay());
            if needs > NARROW {
                found.push(format!(
                    "the banner \"{title}\" makes the window need {needs} px: {:#?}",
                    crate::processing_ui::tests::too_wide(window.overlay().upcast_ref(), NARROW)
                ));
            }
            found.extend(ui::narrow::audit::broken_words(window.upcast_ref()));
            found.extend(overlap(&window, &banner, &window.view_stack(), title));
            shot(&window, &format!("banner {title}"));
        }
        shot(&window, "main window");
        let stack = window.view_stack();
        let pages = stack.pages();
        for index in 0..pages.n_items() {
            let Some(page) = pages.item(index).and_downcast::<adw::ViewStackPage>() else {
                continue;
            };
            stack.set_visible_child(&page.child());
            crate::processing_ui::tests::settle_layout(&window);
            let needs = crate::processing_ui::tests::min_width(&window.overlay());
            if needs > NARROW {
                found.push(format!(
                    "the {:?} tab makes the window need {needs} px: {:#?}",
                    page.title(),
                    crate::processing_ui::tests::too_wide(window.overlay().upcast_ref(), NARROW)
                ));
            }
            found.extend(ui::narrow::audit::broken_words(window.upcast_ref()));
        }
        window.destroy();
        assert!(found.is_empty(), "{found:#?}");
    });
}

/// The window at its narrowest, 360 px, at the usual text size: the tab bar
/// libadwaita draws needs more than that unless the tabs went into a menu.
#[test]
fn the_window_fits_360_px_at_the_usual_text_size() {
    on_gtk_thread(|| {
        // Another test may have left the text scale unset, which makes
        // every sp breakpoint zero.
        let settings = gtk::Settings::default().unwrap();
        let dpi = settings.gtk_xft_dpi();
        settings.set_gtk_xft_dpi(96 * 1024);
        ui::register_resources();
        let app = adw::Application::builder()
            .application_id("com.canonical.Myna.ConfigTest")
            .build();
        let window = ui::MainWindow::new(&app);
        window.set_default_size(NARROW, 640);
        let _alive = dictation_in(&window.general_nav());
        let banner = window.relogin_banner();
        let waiting = Waiting {
            typing: true,
            indicator: true,
        };
        banner.set_title(&waiting.headline());
        banner.set_revealed(true);
        window.present();
        wait_for_rows(&window);
        crate::processing_ui::tests::settle_layout(&window);
        let needs = crate::processing_ui::tests::min_width(&window.overlay());
        let bar = crate::processing_ui::tests::min_width(&window.view_switcher_bar());
        let bar_shown = window.view_switcher_bar().is_visible();
        let allocated = window.width();
        let wide = crate::processing_ui::tests::too_wide(window.overlay().upcast_ref(), NARROW);
        window.destroy();
        settings.set_gtk_xft_dpi(dpi);
        assert!(
            needs <= NARROW,
            "the window's content needs {needs} px in a {allocated} px window; the tab bar needs {bar} (shown: {bar_shown}): {wide:#?}"
        );
    });
}

/// Whether `banner`, drawn in full, runs into the pages under it: it must be
/// allocated the height its wrapped text needs, and end above the pages.
fn overlap(
    window: &ui::MainWindow,
    banner: &adw::Banner,
    pages: &adw::ViewStack,
    title: &str,
) -> Vec<String> {
    let mut found = Vec::new();
    let needs = banner.measure(gtk::Orientation::Vertical, banner.width()).0;
    if banner.height() < needs {
        found.push(format!(
            "the banner \"{title}\" is given {} px of height and needs {needs}",
            banner.height()
        ));
    }
    let bottom = banner
        .compute_bounds(window)
        .map_or(0.0, |b| b.y() + b.height());
    let top = pages.compute_bounds(window).map_or(0.0, |b| b.y());
    if bottom > top + 0.5 {
        found.push(format!(
            "the banner \"{title}\" ends at {bottom}, over the pages that start at {top}"
        ));
    }
    found
}

/// Until the setups list has its rows and the sweep of them is done.
fn wait_for_rows(window: &ui::MainWindow) {
    let start = Instant::now();
    loop {
        crate::processing_ui::tests::pump(50);
        let mut all = Vec::new();
        crate::processing_ui::tests::all(window.upcast_ref(), &mut all);
        let rows = all.iter().any(|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|l| l.label() == "Interpreter")
        });
        if rows || start.elapsed().as_secs() > 5 {
            break;
        }
    }
    crate::processing_ui::tests::settle_layout(window);
}

/// A picture of `window` when `MYNA_NARROW_SHOTS` names a folder.
fn shot(window: &impl IsA<gtk::Widget>, name: &str) {
    if let Some(dir) = crate::processing_ui::tests::shots_dir() {
        crate::processing_ui::tests::save_shot(
            window,
            &dir.join(format!(
                "{}.png",
                crate::processing_ui::tests::file_name(name)
            )),
        );
    }
}

/// The wizard: its Next bar and the page above it.
#[test]
fn the_wizard_keeps_its_words_whole_and_its_status_above_next_at_large_text() {
    on_gtk_thread(|| {
        let _text = NarrowWindow::large_text();
        ui::register_resources();
        let app = adw::Application::builder()
            .application_id("com.canonical.Myna.ConfigTest")
            .build();
        let window = ui::OnboardingWindow::new(&app);
        window.set_default_size(NARROW, 640);
        let page = ui::OnboardingComponents::new();
        page.show_status(ui::ComponentsStatus::Installing(
            "Installing the Parakeet speech model, 41 MB of 650 MB",
            0.3,
        ));
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
        toolbar.set_content(Some(&page));
        window.navigation().add(&adw::NavigationPage::with_tag(
            &toolbar,
            "Install",
            "components",
        ));
        window.present();
        crate::processing_ui::tests::settle_layout(&window);
        // The page scrolls to its status line from an idle, which can run
        // after the layout has gone quiet; the status is read where it stays.
        let scroller = page.child().and_downcast::<gtk::ScrolledWindow>().unwrap();
        let adjustment = scroller.vadjustment();
        let start = Instant::now();
        while adjustment.upper() > adjustment.page_size()
            && adjustment.value() < adjustment.upper() - adjustment.page_size() - 1.0
            && start.elapsed() < std::time::Duration::from_secs(5)
        {
            crate::processing_ui::tests::pump(10);
        }
        crate::processing_ui::tests::settle_layout(&window);
        let mut found = ui::narrow::audit::broken_words(window.upcast_ref());
        let needs = crate::processing_ui::tests::min_width(&window.overlay());
        if needs > NARROW {
            found.push(format!(
                "the window needs {needs} px: {:#?}",
                crate::processing_ui::tests::too_wide(window.overlay().upcast_ref(), NARROW)
            ));
        }
        let status = page.status_label();
        let bar = window.forward_button();
        let status_bottom = status
            .compute_bounds(&window)
            .map(|b| b.y() + b.height())
            .unwrap_or_default();
        let next_top = bar
            .compute_bounds(&window)
            .map(|b| b.y())
            .unwrap_or_default();
        if status_bottom > next_top {
            found.push(format!(
                "the status ends at {status_bottom}, under Next at {next_top}"
            ));
        }
        shot(&window, "wizard components");
        window.destroy();
        assert!(found.is_empty(), "{found:#?}");
    });
}

/// The sweep of labels is not periodic: an idle window, a resize and a label
/// whose text changes cost no sweep; a page that gains children costs one.
#[test]
fn an_idle_window_runs_no_sweep_and_new_children_run_one() {
    on_gtk_thread(|| {
        let _text = NarrowWindow::large_text();
        ui::register_resources();
        let app = adw::Application::builder()
            .application_id("com.canonical.Myna.ConfigTest")
            .build();
        let window = ui::MainWindow::new(&app);
        window.set_default_size(NARROW, 640);
        let _alive = dictation_in(&window.general_nav());
        window.present();
        crate::processing_ui::tests::settle_layout(&window);
        crate::processing_ui::tests::pump(300);
        let (before, _) = ui::narrow::sweep_stats();

        // A live status: a label's text changes many times.
        let live = gtk::Label::new(Some("Listening"));
        let page = window.general_nav().visible_page().unwrap();
        let mut labels = Vec::new();
        crate::processing_ui::tests::all(page.upcast_ref(), &mut labels);
        let label = labels
            .iter()
            .find_map(|w| w.downcast_ref::<gtk::Label>())
            .expect("a label")
            .clone();
        for n in 0..20 {
            label.set_label(&format!("Listening {n}"));
            crate::processing_ui::tests::pump(40);
        }
        // A resize.
        window.set_default_size(NARROW + 40, 640);
        crate::processing_ui::tests::pump(300);
        window.set_default_size(NARROW, 700);
        crate::processing_ui::tests::pump(1000);
        assert_eq!(ui::narrow::sweep_stats().0, before, "no sweep while idle");

        // New children are swept, once, and only then.
        live.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let boxed = crate::graph_editor_ui::find(&page.clone().upcast(), &|w| {
            w.is::<gtk::Box>() && w.first_child().is_some()
        })
        .and_downcast::<gtk::Box>()
        .expect("a box");
        boxed.append(&live);
        crate::processing_ui::tests::pump(300);
        let (after, _) = ui::narrow::sweep_stats();
        assert!(after > before, "a new child is swept");
        assert_eq!(live.ellipsize(), gtk::pango::EllipsizeMode::None);
        crate::processing_ui::tests::pump(500);
        assert_eq!(ui::narrow::sweep_stats().0, after, "and then no more");
        window.destroy();
    });
}

/// A label added to a window is swept before the next paint, even while
/// other work keeps the main loop busy: a sweep that waits for an idle
/// moment is laid out first (and read by a test or a person) as libadwaita
/// made it, ellipsized or breaking words, which flaked under load on Noble.
#[test]
fn a_new_label_is_swept_before_the_main_loop_goes_idle() {
    on_gtk_thread(|| {
        let _text = NarrowWindow::large_text();
        ui::register_resources();
        let app = adw::Application::builder()
            .application_id("com.canonical.Myna.ConfigTest")
            .build();
        let window = ui::MainWindow::new(&app);
        window.set_default_size(NARROW, 640);
        let _alive = dictation_in(&window.general_nav());
        window.present();
        crate::processing_ui::tests::settle_layout(&window);

        // Work that is always ready at the priority of a redraw.
        let busy = glib::idle_add_local_full(
            glib::Priority::from(i32::try_from(gtk::gdk::PRIORITY_REDRAW).unwrap()),
            || glib::ControlFlow::Continue,
        );
        let label = gtk::Label::builder()
            .label("Listen to")
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let boxed = crate::graph_editor_ui::find(&window.general_nav().upcast(), &|w| {
            w.is::<gtk::Box>() && w.first_child().is_some()
        })
        .and_downcast::<gtk::Box>()
        .expect("a box");
        boxed.append(&label);
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }
        let ellipsize = label.ellipsize();
        busy.remove();
        assert_eq!(ellipsize, gtk::pango::EllipsizeMode::None);
        window.destroy();
    });
}

/// A screen reader says a control's name and role: a control with no name is
/// "button" and nothing else; one laid out at no size is not there to the eye.
#[test]
fn every_control_of_every_page_has_a_name_and_room() {
    on_gtk_thread(|| {
        let mut found = Vec::new();
        for (name, build) in &every_page() {
            let window = NarrowWindow::large_text();
            let (_alive, place, measured) = build();
            found.extend(window.unnamed(name, &place, &measured));
        }
        assert!(found.is_empty(), "{found:#?}");
    });
}

/// The audit above must see a control with no name, or it proves nothing.
#[test]
fn the_name_audit_finds_an_icon_button_with_no_name() {
    on_gtk_thread(|| {
        let bare = gtk::Button::from_icon_name("edit-delete-symbolic");
        let tipped = gtk::Button::from_icon_name("edit-delete-symbolic");
        tipped.set_tooltip_text(Some("Delete"));
        let labelled = gtk::Button::from_icon_name("edit-delete-symbolic");
        labelled.update_property(&[gtk::accessible::Property::Label("Delete")]);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        for button in [&bare, &tipped, &labelled] {
            row.append(button);
        }
        let window = gtk::Window::builder().child(&row).build();
        window.present();
        crate::processing_ui::tests::settle_layout(&window);
        let found = ui::narrow::audit::unnamed_controls(row.upcast_ref());
        window.destroy();
        assert_eq!(found.len(), 1, "{found:#?}");
    });
}

/// The overlap and height walks must see what they are for.
#[test]
fn the_layout_audits_find_a_suffix_on_its_title_and_a_row_cut_short() {
    on_gtk_thread(|| {
        let grid = gtk::Grid::new();
        grid.attach(&gtk::Label::new(Some("Title of the row")), 0, 0, 1, 1);
        grid.attach(&gtk::Button::with_label("Suffix"), 0, 0, 1, 1);
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&grid);
        let window = gtk::Window::builder().child(&page).build();
        window.present();
        crate::processing_ui::tests::settle_layout(&window);
        let overlap = ui::narrow::audit::overlapping_siblings(page.upcast_ref());
        let short = ui::narrow::audit::short_widgets(page.upcast_ref());
        window.destroy();
        assert_eq!(overlap.len(), 1, "{overlap:#?}");
        // The button shares the title's cell and gets the title's height.
        assert!(short.iter().any(|s| s.contains("GtkButton")), "{short:#?}");
    });
}
