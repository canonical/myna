//! The held-text draft above the pill: what it shows, that the window makes
//! room for it, and that it drains away only once nothing is held. Gated like
//! the other GTK suites (`ui-check`).

use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use myna_hud::bubble::{DRAIN_MS, MAX_WIDTH};
use myna_hud::states::state_to_descriptor;
use myna_hud::window::HudWindow;
use myna_platform::Profile;

fn pump_for(period: Duration) {
    let end = Instant::now() + period;
    let context = gtk::glib::MainContext::default();
    while Instant::now() < end {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn covers_content(hud: &HudWindow) -> (i32, i32) {
    let window = hud.window();
    let (width, height) = window.default_size();
    let (minimum, ..) = window.measure(gtk::Orientation::Vertical, width);
    assert!(
        height >= minimum,
        "default {width}x{height} under the content's {minimum}"
    );
    (width, height)
}

#[test]
fn the_draft_shows_above_the_pill_and_drains_once_nothing_is_held() {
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
            .application_id("com.canonical.Myna.HudDraftTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).expect("register");
        let hud = HudWindow::new(&app, Profile::Generic);
        hud.apply_descriptor(state_to_descriptor(Some("recording"), ""));
        let (_, pill) = covers_content(&hud);
        let bubble = hud.draft();
        assert!(!bubble.widget().is_visible(), "nothing held, no bubble");

        hud.set_draft("The quick brown fox.", "jumps & runs");
        assert!(bubble.widget().is_visible());
        assert_eq!(bubble.label().text(), "The quick brown fox. jumps & runs");
        let (_, held) = covers_content(&hud);
        assert!(held > pill, "the window makes room for the bubble");

        hud.set_draft(&"the quick brown fox ".repeat(40), "");
        let (width, wrapped) = covers_content(&hud);
        assert_eq!(width, MAX_WIDTH, "a long draft wraps at the widest");
        assert!(wrapped > held, "on more lines");

        // Text back while the bubble drains keeps it up.
        hud.set_draft("", "");
        assert!(bubble.widget().is_visible(), "drains before it goes");
        hud.set_draft("Again.", "");
        pump_for(Duration::from_millis(DRAIN_MS * 2));
        assert!(bubble.widget().is_visible(), "new text outlives the drain");

        hud.set_draft("", "");
        pump_for(Duration::from_millis(DRAIN_MS * 2));
        assert!(!bubble.widget().is_visible(), "gone once drained");
        let (_, after) = covers_content(&hud);
        assert_eq!(after, pill, "the window gives the room back");
    });
}
