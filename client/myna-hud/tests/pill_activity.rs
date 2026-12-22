//! What the pill's line says about a long step, and that it keeps counting.
//! Gated like the other GTK suites (`ui-check`).

use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use myna_core::activity::{Activity, Kind};
use myna_hud::pill::Pill;
use myna_hud::states::{state_to_descriptor, wire};
use myna_platform::Profile;

fn label_text(root: &gtk::Widget) -> Option<String> {
    if let Some(label) = root.downcast_ref::<gtk::Label>() {
        if label.has_css_class("myna-hud-label") {
            return Some(label.text().to_string());
        }
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(text) = label_text(&widget) {
            return Some(text);
        }
        child = widget.next_sibling();
    }
    None
}

fn line(pill: &Pill) -> String {
    label_text(pill.widget().upcast_ref()).unwrap_or_default()
}

/// Runs the main loop until `done` holds or `limit` passes; a loaded machine
/// can hold a one-second tick back well past its second.
fn pump_until(limit: Duration, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + limit;
    let context = gtk::glib::MainContext::default();
    while Instant::now() < end && !done() {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn working(started_ago_ms: i64) -> Activity {
    Activity {
        kind: Kind::Step,
        text: "Ask AI".into(),
        status: "Thinking".into(),
        since_ms: gtk::glib::real_time() / 1000 - started_ago_ms,
        show_after_s: 5,
        hint: "Esc to skip".into(),
        ..Default::default()
    }
}

#[test]
fn a_long_step_takes_the_line_counts_on_and_gives_it_back() {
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
        let pill = Pill::new(Profile::Generic);
        pill.apply_descriptor(state_to_descriptor(Some(wire::FINALIZING), "Finishing"));
        assert_eq!(line(&pill), "Finishing");

        pill.set_activity(Some(working(1_000)));
        assert_eq!(line(&pill), "Finishing", "not shown before its threshold");

        pill.set_activity(Some(working(64_500)));
        let first = line(&pill);
        assert!(
            first.starts_with("Ask AI \u{b7} Thinking \u{b7} 1:0"),
            "{first}"
        );
        assert!(!first.contains("Esc"), "no hint where Escape is not held");
        pump_until(Duration::from_secs(10), || line(&pill) != first);
        let later = line(&pill);
        assert_ne!(later, first, "the elapsed time counts on by itself");

        pill.set_escape_hint(true);
        pill.set_activity(Some(working(64_500)));
        assert!(
            line(&pill).ends_with("\u{b7} Esc to skip"),
            "{}",
            line(&pill)
        );

        pill.set_activity(None);
        assert_eq!(line(&pill), "Finishing", "the daemon's own line returns");
    });
}
