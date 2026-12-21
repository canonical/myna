//! What the component step shows while snapd installs the model, replaying
//! the task sequence of change 3184 (2026-12-12, first install from the edge
//! PPA): the snap downloads, then the model component's task sits at 1/1
//! with no bytes for 2.5 minutes, then bytes arrive. Charles saw the
//! percentage vanish and the page read as stuck.

use std::time::Duration;

use gtk4::prelude::*;

use myna_control::snap_changes::ChangeInProgress;

mod install_rig;
use install_rig::{MODEL, SNAP, Shown, change, downloading, gated, open, settle};

#[test]
fn the_page_keeps_its_place_while_the_store_has_not_started_the_model() {
    if !gated() {
        return;
    }
    let rig = open(Vec::new());
    let (snapd, ui) = (&rig.snapd, &rig.ui);
    rig.install();

    let mut points: Vec<(&str, Shown)> = Vec::new();
    let mut shots = 0;
    let mut at = |name: &'static str, frame: Vec<ChangeInProgress>, wait: u64| {
        let point = rig.at(&mut shots, name, frame, wait);
        points.push((name, point));
    };
    // The prompt is answered; snapd has planned nothing yet.
    at("start", Vec::new(), 100);
    at("snap 50%", change(("Doing", SNAP / 2, SNAP), None), 100);
    at("snap done", change(("Done", SNAP, SNAP), None), 100);
    // The component's task runs at 1/1, labelless, with no bytes.
    let quiet = || change(("Done", SNAP, SNAP), Some(("Doing", 1, 1)));
    at("model 1/1, just started", quiet(), 60);
    at("model 1/1, quiet for a while", quiet(), 600);
    at("model bytes", downloading(MODEL / 10), 100);
    at("model half", downloading(MODEL / 2), 100);
    at(
        "model done, mounting",
        change(("Done", SNAP, SNAP), Some(("Done", MODEL, MODEL))),
        100,
    );
    snapd.change.borrow_mut().clear();
    snapd.end(None);
    settle(Duration::from_millis(100));
    ui.window().close();

    let mut previous = 0.0;
    for (name, point) in &points {
        assert!(
            point.text.contains("speech-to-text model") && point.spinning,
            "{name}: the page names no step: {:?}",
            point.text
        );
        if name.starts_with("model") && !name.ends_with("mounting") {
            assert!(
                point.text.contains('%') || point.text.contains("store"),
                "{name}: the page shows no position: {:?}",
                point.text
            );
        }
        // BAR
        let bar = point.bar.unwrap_or_else(|| panic!("{name}: no bar"));
        assert!(bar >= previous, "{name}: the bar went back to {bar}");
        previous = bar;
    }
    let by = |name: &str| &points.iter().find(|(n, _)| *n == name).unwrap().1;
    assert!(
        by("model 1/1, quiet for a while").text.contains("store"),
        "a quiet download does not say it waits for the store: {:?}",
        by("model 1/1, quiet for a while").text
    );
    assert!(
        !by("model 1/1, just started").text.contains("store"),
        "a download just started already blames the store: {:?}",
        by("model 1/1, just started").text
    );
    assert!(
        !by("model bytes").text.contains("store"),
        "bytes arrive and the page still waits: {:?}",
        by("model bytes").text
    );
}
