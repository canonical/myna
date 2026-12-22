//! A draft held before the window is shown still sizes the window for its
//! bubble. A HUD that starts after the dictation did gets the draft with the
//! state, while GTK reports every widget of an unshown window as not
//! visible; a mapped toplevel then ignores a later default size, so the
//! window would stay the pill's. Gated like the other GTK suites
//! (`ui-check`).

use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use myna_hud::window::HudWindow;
use myna_platform::Profile;

#[test]
fn a_draft_held_before_the_window_shows_makes_room_for_the_bubble() {
    if std::env::var_os("MYNA_HUD_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_HUD_GTK_TESTS=1 under Xvfb");
        return;
    }
    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: this binary has one test, with no other environment readers;
    // GTK and its worker threads have not been initialized yet.
    unsafe {
        std::env::set_var("GSETTINGS_BACKEND", "memory");
    }
    gtk::test_synced(|| {
        gtk::init().expect("display");
        adw::init().expect("libadwaita");
        let app = adw::Application::builder()
            .application_id("com.canonical.Myna.HudLateDraftTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).expect("register");
        let hud = HudWindow::new(&app, Profile::Generic);
        let window = hud.window();
        hud.set_draft("the quick brown fox", "");
        let (width, held) = window.default_size();
        assert!(!window.is_visible(), "the window is not shown yet");
        // The scroller asks for little at its minimum and for its text at its
        // natural size: what a window that maps once must be given.
        let (_, natural, ..) = window.measure(gtk::Orientation::Vertical, width);
        assert!(
            held >= natural,
            "default height {held} under the {natural} the bubble and pill take"
        );
    });
}
