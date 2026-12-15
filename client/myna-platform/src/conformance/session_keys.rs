//! The session keys suite: the backend-neutral invariants of
//! [`crate::session_keys`].

#![expect(clippy::expect_used, reason = "conformance test harness")]
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::Report;
use crate::session_keys::{GrabError, Key, SessionKeys};

/// Sets up one case over a desktop with an application holding the focus.
pub trait Fixture {
    /// A fresh backend, and the application with the focus has received no
    /// key yet.
    fn setup(&mut self) -> Box<dyn SessionKeys>;

    /// The user presses and releases `key` once. Returns after the desktop
    /// has had time to deliver it wherever it goes.
    fn press(&mut self, key: Key);

    /// A press and release that is held on, so the key repeats `repeats`
    /// times before it is released.
    fn hold(&mut self, key: Key, repeats: usize);

    /// How many presses of `key` the focused application has received.
    fn app_received(&mut self, key: Key) -> usize;
}

const SETTLE: Duration = Duration::from_millis(150);

fn counter() -> (Arc<AtomicUsize>, Box<dyn Fn() + Send + Sync>) {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    (
        count,
        Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }),
    )
}

/// Wait up to a second for `count` to reach `want`.
fn reaches(count: &AtomicUsize, want: usize) -> bool {
    let until = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        if count.load(Ordering::SeqCst) >= want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    count.load(Ordering::SeqCst) >= want
}

/// Run every check against `fixture`'s backend. Panics on a violation.
pub fn run(fixture: &mut dyn Fixture) -> Report {
    let mut report = Report::default();
    let key = Key::Escape;

    let backend = fixture.setup();
    if !backend.capabilities().grab {
        let (_, on_press) = counter();
        assert!(
            matches!(backend.grab(key, on_press), Err(GrabError::Unavailable(_))),
            "a backend that cannot grab says unavailable"
        );
        report.passed.push("no_grab_says_unavailable");
        report.not_applicable.extend([
            "ungrabbed_key_reaches_the_application",
            "grabbed_key_goes_to_the_session_only",
            "dropping_gives_the_key_back",
            "a_key_can_be_grabbed_again",
            "every_press_is_reported",
            "a_held_key_is_one_press",
        ]);
        return report;
    }

    let mut backend = backend;
    fixture.press(key);
    assert_eq!(
        fixture.app_received(key),
        1,
        "ungrabbed_key_reaches_the_application"
    );
    report.passed.push("ungrabbed_key_reaches_the_application");

    let (count, on_press) = counter();
    let held = backend.grab(key, on_press).expect("a key can be grabbed");
    fixture.press(key);
    assert!(reaches(&count, 1), "grabbed_key_goes_to_the_session_only");
    assert_eq!(
        fixture.app_received(key),
        1,
        "grabbed_key_goes_to_the_session_only: the application got it too"
    );
    report.passed.push("grabbed_key_goes_to_the_session_only");

    fixture.press(key);
    fixture.press(key);
    assert!(reaches(&count, 3), "every_press_is_reported");
    std::thread::sleep(SETTLE);
    assert_eq!(count.load(Ordering::SeqCst), 3, "every_press_is_reported");
    report.passed.push("every_press_is_reported");

    fixture.hold(key, 5);
    assert!(reaches(&count, 4), "a_held_key_is_one_press");
    std::thread::sleep(SETTLE);
    assert_eq!(count.load(Ordering::SeqCst), 4, "a_held_key_is_one_press");
    report.passed.push("a_held_key_is_one_press");

    drop(held);
    std::thread::sleep(SETTLE);
    let before = fixture.app_received(key);
    fixture.press(key);
    std::thread::sleep(SETTLE);
    assert_eq!(
        fixture.app_received(key),
        before + 1,
        "dropping_gives_the_key_back"
    );
    assert_eq!(
        count.load(Ordering::SeqCst),
        4,
        "dropping_gives_the_key_back"
    );
    report.passed.push("dropping_gives_the_key_back");

    backend = fixture.setup();
    let (again, on_press) = counter();
    let held = backend.grab(key, on_press).expect("grabbed again");
    fixture.press(key);
    assert!(reaches(&again, 1), "a_key_can_be_grabbed_again");
    drop(held);
    let (third, on_press) = counter();
    let _held = backend.grab(key, on_press).expect("and once more");
    fixture.press(key);
    assert!(reaches(&third, 1), "a_key_can_be_grabbed_again");
    report.passed.push("a_key_can_be_grabbed_again");
    report
}
