//! A HUD told to quit when idle quits once its pill has stayed hidden that
//! long, and not while the pill shows. Gated like the other GTK suites
//! (`ui-check`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use myna_hud::states::state_to_descriptor;
use myna_hud::window::HudWindow;
use myna_platform::Profile;

fn spin(ms: u64) {
    let until = std::time::Instant::now() + Duration::from_millis(ms);
    while std::time::Instant::now() < until {
        gtk::glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_hud_quits_after_a_hidden_stretch_and_not_during_a_shown_one() {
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
            .application_id("com.canonical.Myna.HudIdleExitTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).expect("register");
        let quit = Rc::new(Cell::new(false));
        let flag = Rc::clone(&quit);
        let hud = HudWindow::new(&app, Profile::Generic);
        hud.set_idle_exit(Duration::from_millis(300), move || flag.set(true));

        hud.apply_descriptor(state_to_descriptor(Some("recording"), ""));
        spin(600);
        assert!(!quit.get(), "a shown pill keeps the HUD up");

        hud.apply_descriptor(state_to_descriptor(Some("idle"), ""));
        spin(150);
        hud.apply_descriptor(state_to_descriptor(Some("recording"), ""));
        spin(400);
        assert!(
            !quit.get(),
            "a pill that showed again cancels the countdown"
        );

        hud.apply_descriptor(state_to_descriptor(Some("idle"), ""));
        let main = gtk::glib::MainContext::default();
        let until = std::time::Instant::now() + Duration::from_secs(3);
        while !quit.get() && std::time::Instant::now() < until {
            main.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(quit.get(), "a pill hidden for the whole period quits");
    });
}
