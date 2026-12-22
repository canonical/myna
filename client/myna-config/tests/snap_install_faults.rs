//! What the components step shows when an install stalls, fails or is
//! interrupted, replayed against a fake snapd: a download that stops, snapd
//! errors, snapd away and back, and Settings restarted mid-install. At each
//! point the page says what is happening, never claims success, and once
//! the install has failed offers a way on that works.
//!
//! The snapd and store wording is what the store incident log and CI runs
//! recorded (~/myna-store-incidents/LOG.md); the disk-full, undone and
//! missing-component reports are modelled on snapd's wording and unverified.

#![expect(clippy::unwrap_used, reason = "integration test")]

use std::time::Duration;

use gtk4::prelude::*;

mod install_rig;
use install_rig::{
    MODEL, Rig, SNAP, Shown, change, downloading, failed, gated, numbered, open, open_after,
    settle, snap_failure, succeeded, undone,
};

/// A store 503 on an assertions fetch, as CI logged it on 2026-11-12.
const STORE_503: &str = "error: cannot perform the following tasks:\n- Fetch and check assertions for snap \"myna-parakeet\" (95) (cannot fetch assertion: got unexpected HTTP status code 503 via GET to \"https://api.snapcraft.io/v2/assertions/snap-revision/x\")";
const NO_STORE: &str = "error: unable to contact snap store";
const DROPPED: &str = "error: cannot perform the following tasks:\n- Download component \"myna-parakeet+model-parakeet-int8\" (read tcp 192.168.1.5:41234->185.125.188.58:443: read: connection reset by peer)";
const NO_DISK: &str = "error: cannot perform the following tasks:\n- Download component \"myna-parakeet+model-parakeet-int8\" (write /var/lib/snapd/cache/x.partial: no space left on device)";
const NO_SNAPD: &str = "error: cannot communicate with server: Post \"http://localhost/v2/snaps/myna-parakeet\": dial unix /run/snapd.socket: connect: no such file or directory";
const UNDONE: &str = "error: change finished in status \"Undone\" with no error message";
const NO_COMPONENT: &str = "error: cannot install \"myna-parakeet+model-parakeet-int8\": snap \"myna-parakeet\" has no component \"model-parakeet-int8\"";

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "test download fraction of MODEL bytes to u64"
)]
fn pct(fraction: f64) -> u64 {
    (MODEL as f64 * fraction) as u64
}

/// The page after a failed install: stopped, said so, and offers Install.
fn assert_failed_and_retryable(rig: &Rig, point: &Shown, words: &[&str]) {
    assert!(!point.spinning, "still spinning: {:?}", point.text);
    assert!(point.bar.is_none(), "a bar stays: {:?}", point.bar);
    assert!(rig.can_install(), "no way on: Install is not offered");
    let text = point.text.to_lowercase();
    assert!(text.contains("failed"), "does not say it failed: {text:?}");
    assert!(
        text.contains("try again"),
        "does not say how to go on: {text:?}"
    );
    for word in words {
        assert!(text.contains(word), "{word:?} missing from {text:?}");
    }
    assert!(!text.contains('%'), "claims a position: {text:?}");
}

/// A set-up that fails with `report` after 60 % of the model, then the
/// retry that works from the start.
fn fails_after_sixty_percent(report: &str, words: &[&str], name: &str) {
    let rig = open(Vec::new());
    let mut shots = 0;
    rig.install();
    rig.at(
        &mut shots,
        &format!("{name}: 60 %"),
        downloading(pct(0.6)),
        100,
    );
    // Bytes keep arriving: a picture taken meanwhile must not read as a stall.
    let before = rig.at(
        &mut shots,
        &format!("{name}: still going"),
        downloading(pct(0.61)),
        60,
    );
    assert!(
        before.spinning && before.text.contains('%'),
        "{:?}",
        before.text
    );
    rig.snapd.change.borrow_mut().clear();
    rig.snapd.end(Some(snap_failure(report)));
    let after = rig.look(&mut shots, &format!("{name}: failed"), 200);
    assert_failed_and_retryable(&rig, &after, words);

    // Install again: a new run, from the start, not the old 60 %.
    rig.install();
    let again = rig.at(
        &mut shots,
        &format!("{name}: retry"),
        downloading(pct(0.1)),
        100,
    );
    assert_eq!(rig.snapd.set_ups.get(), 2, "Install did not start a run");
    assert!(again.spinning, "{:?}", again.text);
    assert!(
        again.bar.is_some_and(|bar| bar < 0.3),
        "the retry did not start over: {:?}",
        again.bar
    );
    assert!(
        !again.text.to_lowercase().contains("failed"),
        "{:?}",
        again.text
    );
    rig.snapd.end(None);
    settle(Duration::from_millis(100));
    rig.ui.window().close();
}

fn download_that_never_moves() {
    let rig = open(Vec::new());
    let mut shots = 0;
    rig.install();
    let quiet = || change(("Done", SNAP, SNAP), Some(("Doing", 1, 1)));
    let started = rig.at(&mut shots, "never moves: just started", quiet(), 60);
    assert!(!started.text.contains("store"), "{:?}", started.text);
    let waiting = rig.look(&mut shots, "never moves: waiting", 500);
    assert!(
        waiting.text.contains("Waiting for the store"),
        "{:?}",
        waiting.text
    );
    // Past the stuck threshold the page says what to check.
    let stuck = rig.look(&mut shots, "never moves: stuck", 3000);
    let text = stuck.text.to_lowercase();
    assert!(stuck.spinning, "{text:?}");
    assert!(
        text.contains("internet connection"),
        "a stuck download offers nothing to check: {text:?}"
    );
    assert!(stuck.bar.is_some(), "the bar went");
    assert!(!rig.can_install(), "Install offered while the run goes");
    rig.snapd.end(None);
    settle(Duration::from_millis(100));
    rig.ui.window().close();
}

fn snapd_goes_away_and_comes_back() {
    let rig = open(Vec::new());
    let mut shots = 0;
    rig.install();
    let moving = rig.at(&mut shots, "snapd away: 30 %", downloading(pct(0.3)), 100);
    let before = moving.bar.unwrap();
    rig.snapd.away.set(true);
    let silent = rig.look(&mut shots, "snapd away: silent", 500);
    assert!(
        silent.text.contains("not answering"),
        "a silent snapd still reads as a download: {:?}",
        silent.text
    );
    assert!(
        silent.spinning && silent.bar.unwrap() >= before,
        "{:?}",
        silent.text
    );
    rig.snapd.away.set(false);
    let back = rig.at(&mut shots, "snapd away: back", downloading(pct(0.35)), 150);
    assert!(
        back.text.contains('%') && !back.text.contains("not answering"),
        "{:?}",
        back.text
    );
    assert!(back.bar.unwrap() >= before);
    rig.snapd.end(None);
    settle(Duration::from_millis(100));
    rig.ui.window().close();
}

fn network_drops_and_comes_back() {
    let rig = open(Vec::new());
    let mut shots = 0;
    rig.install();
    let moving = rig.at(&mut shots, "network: 43 %", downloading(pct(0.43)), 100);
    let held = moving.bar.unwrap();
    let dropped = rig.look(&mut shots, "network: dropped", 500);
    assert!(
        dropped.text.contains("Waiting for the store"),
        "{:?}",
        dropped.text
    );
    assert_eq!(
        dropped.bar,
        Some(held),
        "the bar moved while nothing arrived"
    );
    let back = rig.at(&mut shots, "network: back", downloading(pct(0.45)), 100);
    assert!(
        back.text.contains('%') && !back.text.contains("store"),
        "{:?}",
        back.text
    );
    assert!(back.bar.unwrap() >= held);
    rig.snapd.end(None);
    settle(Duration::from_millis(100));
    rig.ui.window().close();
}

/// Settings is closed and reopened while snapd goes on with the install.
fn settings_restarted_mid_install(end: &str, report: &str, words: &[&str]) {
    let rig = open(downloading(pct(0.4)));
    let mut shots = 0;
    let following = rig.look(&mut shots, &format!("restart {end}: following"), 500);
    assert!(following.spinning, "{:?}", following.text);
    assert!(
        following.text.contains("speech-to-text model"),
        "{:?}",
        following.text
    );
    assert!(
        following.bar.is_some_and(|bar| bar > 0.0),
        "{:?}",
        following.bar
    );
    assert!(!rig.can_install(), "Install offered over a running install");
    // The change ends as an error.
    *rig.snapd.ended.borrow_mut() = Some(failed(
        "Install \"myna-parakeet\" snap from \"latest/edge/main\" channel",
        report,
    ));
    rig.snapd.change.borrow_mut().clear();
    let after = rig.look(&mut shots, &format!("restart {end}: ended"), 300);
    assert_failed_and_retryable(&rig, &after, words);
    rig.ui.window().close();
}

/// The page after the user stopped an install: snapd undid it, nothing
/// failed, and Install is offered again.
fn assert_offered_again(rig: &Rig, point: &Shown) {
    let text = point.text.to_lowercase();
    assert!(!point.spinning, "still spinning: {text:?}");
    assert!(point.bar.is_none(), "a bar stays: {:?}", point.bar);
    assert!(rig.can_install(), "Install is not offered again");
    assert!(!rig.can_cancel(), "Cancel stays with nothing to stop");
    assert!(
        !text.contains("failed"),
        "a cancel reads as a failure: {text:?}"
    );
    assert!(!text.contains("cancelling"), "still cancelling: {text:?}");
}

/// The user presses Cancel at `fraction` of the model, or with the download
/// quiet (`None`): snapd is asked to abort, the page says it is cancelling,
/// and once snapd has undone the install the offer is back and works.
fn cancelled_while(fraction: Option<f64>, name: &str) {
    let rig = open(Vec::new());
    let mut shots = 0;
    rig.install();
    // The prompt is open and no change exists: nothing to stop yet.
    let asking = rig.look(&mut shots, &format!("{name}: before the change"), 100);
    assert!(asking.spinning, "{:?}", asking.text);
    assert!(!rig.can_cancel(), "Cancel offered before any change runs");
    let frame = match fraction {
        Some(fraction) => downloading(pct(fraction)),
        None => change(("Done", SNAP, SNAP), Some(("Doing", 1, 1))),
    };
    let running = rig.at(&mut shots, &format!("{name}: running"), frame, 100);
    if fraction.is_none() {
        rig.look(&mut shots, &format!("{name}: stuck"), 3000);
    }
    assert!(rig.can_cancel(), "no Cancel while {:?}", running.text);

    rig.cancel();
    let cancelling = rig.look(&mut shots, &format!("{name}: cancelling"), 200);
    assert_eq!(*rig.snapd.aborted.borrow(), ["3184"], "snapd was not asked");
    assert!(
        cancelling.text.to_lowercase().contains("cancelling") && cancelling.spinning,
        "{:?}",
        cancelling.text
    );
    assert!(!rig.can_cancel(), "Cancel offered twice");

    // snapd undoes the change, and the set-up reports it.
    rig.snapd.change.borrow_mut().clear();
    rig.snapd.end(Some(snap_failure(UNDONE)));
    let after = rig.look(&mut shots, &format!("{name}: offered again"), 250);
    assert_offered_again(&rig, &after);

    rig.install();
    let again = rig.at(
        &mut shots,
        &format!("{name}: retry"),
        downloading(pct(0.1)),
        100,
    );
    assert_eq!(rig.snapd.set_ups.get(), 2, "Install did not start a run");
    assert!(
        again.spinning && !again.text.contains("ancel"),
        "{:?}",
        again.text
    );
    rig.snapd.end(None);
    settle(Duration::from_millis(100));
    rig.ui.window().close();
}

/// The button and the run both read snapd's changes after Cancel: the change
/// is aborted by one of them only, since each abort may raise a prompt, and a
/// dismissed one can be asked again.
fn cancelled_while_the_run_reads() {
    let rig = open(Vec::new());
    let mut shots = 0;
    rig.install();
    rig.at(&mut shots, "both read: 40 %", downloading(pct(0.4)), 100);
    rig.snapd.read_takes.set(Duration::from_millis(40));
    settle(Duration::from_millis(100));

    // Dismissed: one prompt, and Cancel can be pressed again.
    let refused = myna_control::ports::SystemConfiguratorError::request_authorization_denied(
        "POST /v2/changes/3184 (abort)".to_owned(),
        403,
        "cancelled".to_owned(),
    );
    *rig.snapd.abort_refused.borrow_mut() = Some(refused);
    rig.cancel();
    settle(Duration::from_millis(300));
    assert!(rig.snapd.aborted.borrow().is_empty(), "asked again at once");
    assert!(rig.can_cancel(), "Cancel is gone after a dismissed prompt");

    rig.cancel();
    settle(Duration::from_millis(300));
    assert_eq!(*rig.snapd.aborted.borrow(), ["3184"], "not asked just once");

    rig.snapd.read_takes.set(Duration::ZERO);
    rig.snapd.change.borrow_mut().clear();
    rig.snapd.end(Some(snap_failure(UNDONE)));
    let after = rig.look(&mut shots, "both read: offered again", 250);
    assert_offered_again(&rig, &after);
    rig.ui.window().close();
}

/// Cancel pressed while the helper is between two snapd changes finds none
/// to abort: it stands until the helper's next change, which is aborted the
/// moment it appears, so the helper's next command never downloads on.
fn cancelled_between_two_changes() {
    let rig = open(Vec::new());
    let mut shots = 0;
    rig.install();
    rig.at(&mut shots, "between: 40 %", downloading(pct(0.4)), 100);
    // The change ended; the helper has not started its next one yet.
    rig.snapd.change.borrow_mut().clear();
    rig.look(&mut shots, "between: gap", 100);
    rig.cancel();
    let waiting = rig.look(&mut shots, "between: cancelling", 200);
    assert!(
        rig.snapd.aborted.borrow().is_empty(),
        "nothing to abort yet"
    );
    assert!(
        waiting.text.to_lowercase().contains("cancelling"),
        "Cancel was dropped: {:?}",
        waiting.text
    );

    // The helper's next command starts a change of its own.
    *rig.snapd.change.borrow_mut() = numbered("3190", ("Doing", 1, SNAP), None);
    rig.look(&mut shots, "between: the next change", 300);
    assert_eq!(
        *rig.snapd.aborted.borrow(),
        ["3190"],
        "the next change was not stopped"
    );

    rig.snapd.change.borrow_mut().clear();
    rig.snapd.end(Some(snap_failure(UNDONE)));
    let after = rig.look(&mut shots, "between: offered again", 250);
    assert_offered_again(&rig, &after);
    assert_eq!(*rig.snapd.aborted.borrow(), ["3190"], "aborted twice");
    rig.ui.window().close();
}

/// Back is held while a model installs, since going back would leave a
/// download nobody sees: it is offered before Install, held for the run and
/// back after Cancel, a failure and a success.
fn back_is_held_while_installing() {
    let rig = open(Vec::new());
    let mut shots = 0;
    assert!(rig.can_go_back(), "no Back before the install");

    rig.install();
    rig.at(&mut shots, "back: 40 %", downloading(pct(0.4)), 100);
    assert!(!rig.can_go_back(), "Back offered while the model installs");

    rig.cancel();
    rig.snapd.change.borrow_mut().clear();
    rig.snapd.end(Some(snap_failure(UNDONE)));
    rig.look_when_offered(&mut shots, "back: cancelled", Duration::from_secs(20));
    assert!(rig.can_go_back(), "Back still held after Cancel");

    rig.install();
    rig.at(&mut shots, "back: again", downloading(pct(0.2)), 100);
    assert!(!rig.can_go_back(), "Back offered during the second run");
    rig.snapd.change.borrow_mut().clear();
    rig.snapd.end(Some(snap_failure(DROPPED)));
    rig.look_when_offered(&mut shots, "back: failed", Duration::from_secs(20));
    assert!(rig.can_go_back(), "Back still held after a failure");

    rig.install();
    rig.at(&mut shots, "back: third", downloading(pct(0.3)), 100);
    assert!(!rig.can_go_back(), "Back offered during the third run");
    rig.snapd.end(None);
    settle(Duration::from_millis(300));
    rig.ui.window().close();
}

/// A dismissed polkit prompt stops nothing: the install goes on, says so
/// by showing its position again, and Cancel can be tried again.
fn cancel_prompt_dismissed() {
    let rig = open(Vec::new());
    let mut shots = 0;
    rig.install();
    rig.at(&mut shots, "dismissed: 30 %", downloading(pct(0.3)), 100);
    *rig.snapd.abort_refused.borrow_mut() = Some(
        myna_control::ports::SystemConfiguratorError::request_authorization_denied(
            "POST /v2/changes/3184 (abort)".to_owned(),
            403,
            "cancelled".to_owned(),
        ),
    );
    rig.cancel();
    let after = rig.at(
        &mut shots,
        "dismissed: still going",
        downloading(pct(0.31)),
        120,
    );
    assert!(rig.snapd.aborted.borrow().is_empty());
    assert!(
        after.spinning && after.text.contains('%'),
        "{:?}",
        after.text
    );
    assert!(
        !after.text.to_lowercase().contains("cancelling"),
        "{:?}",
        after.text
    );
    assert!(rig.can_cancel(), "Cancel is gone after a dismissed prompt");
    rig.snapd.end(None);
    settle(Duration::from_millis(100));
    rig.ui.window().close();
}

/// Settings reopened over an install it did not start: Cancel stops it too.
fn cancelled_after_a_restart() {
    let rig = open(downloading(pct(0.4)));
    let mut shots = 0;
    let following = rig.look(&mut shots, "restart cancel: following", 500);
    assert!(following.spinning, "{:?}", following.text);
    assert!(rig.can_cancel(), "no Cancel on a followed install");
    rig.cancel();
    rig.look(&mut shots, "restart cancel: cancelling", 200);
    assert_eq!(*rig.snapd.aborted.borrow(), ["3184"]);
    *rig.snapd.ended.borrow_mut() = Some(undone(SUMMARY));
    rig.snapd.change.borrow_mut().clear();
    let after = rig.look(&mut shots, "restart cancel: offered again", 400);
    assert_offered_again(&rig, &after);
    rig.ui.window().close();
}

const SUMMARY: &str = "Install \"myna-parakeet\" snap from \"latest/edge/main\" channel";

/// Settings is opened after snapd ended the install as `earlier`, with
/// nothing running: the page says what failed, not the first offer.
fn reopened_after(name: &str, earlier: Vec<myna_control::activity::Activity>, words: &[&str]) {
    let rig = open_after(Vec::new(), earlier);
    let mut shots = 0;
    let first = rig.look(&mut shots, &format!("{name}: reopened"), 300);
    assert_failed_and_retryable(&rig, &first, words);
    // The way on works: Install starts a run, and the failure is gone.
    rig.install();
    let again = rig.at(
        &mut shots,
        &format!("{name}: retry"),
        downloading(pct(0.1)),
        150,
    );
    assert_eq!(rig.snapd.set_ups.get(), 1, "Install did not start a run");
    assert!(again.spinning, "{:?}", again.text);
    assert!(
        !again.text.to_lowercase().contains("failed"),
        "{:?}",
        again.text
    );
    rig.snapd.end(None);
    settle(Duration::from_millis(100));
    rig.ui.window().close();
}

/// The last install worked, or none ever ran: nothing to report.
fn reopened_with_nothing_to_report(name: &str, history: Vec<myna_control::activity::Activity>) {
    let rig = open_after(Vec::new(), history);
    let mut shots = 0;
    let first = rig.look(&mut shots, &format!("{name}: reopened"), 300);
    assert!(
        !first.text.to_lowercase().contains("failed"),
        "{name}: {:?}",
        first.text
    );
    assert!(rig.can_install(), "{name}: Install is not offered");
    rig.ui.window().close();
}

#[test]
#[expect(clippy::too_many_lines, reason = "integration test scenario")]
fn a_stalled_or_failing_install_says_so_and_offers_a_way_on() {
    type Scenario = (&'static str, Box<dyn Fn()>);
    if !gated() {
        return;
    }
    let scenarios: Vec<Scenario> = vec![
        (
            "a download that never moves",
            Box::new(download_that_never_moves),
        ),
        (
            "snapd away and back",
            Box::new(snapd_goes_away_and_comes_back),
        ),
        (
            "the network drops and returns",
            Box::new(network_drops_and_comes_back),
        ),
        (
            "the connection resets after 60 %",
            Box::new(|| fails_after_sixty_percent(DROPPED, &["internet connection"], "reset")),
        ),
        (
            "no network at all",
            Box::new(|| fails_after_sixty_percent(NO_STORE, &["internet connection"], "no store")),
        ),
        (
            "store 5xx",
            Box::new(|| fails_after_sixty_percent(STORE_503, &["503", "store"], "503")),
        ),
        (
            "disk full",
            Box::new(|| fails_after_sixty_percent(NO_DISK, &["disk space"], "disk")),
        ),
        (
            "snapd gone when the install fails",
            Box::new(|| fails_after_sixty_percent(NO_SNAPD, &["snap service"], "no snapd")),
        ),
        (
            "change undone",
            Box::new(|| fails_after_sixty_percent(UNDONE, &["undid"], "undone")),
        ),
        (
            "component missing",
            Box::new(|| fails_after_sixty_percent(NO_COMPONENT, &["log"], "no component")),
        ),
        (
            "Settings restarted, the install then fails",
            Box::new(|| settings_restarted_mid_install("fails", DROPPED, &["internet connection"])),
        ),
        (
            "Cancel while the download moves",
            Box::new(|| cancelled_while(Some(0.4), "cancel moving")),
        ),
        (
            "Cancel while the download is stuck",
            Box::new(|| cancelled_while(None, "cancel stuck")),
        ),
        (
            "Cancel between two snapd changes",
            Box::new(cancelled_between_two_changes),
        ),
        (
            "Cancel while the run reads the same change",
            Box::new(cancelled_while_the_run_reads),
        ),
        (
            "Back while a model installs",
            Box::new(back_is_held_while_installing),
        ),
        (
            "Cancel with the polkit prompt dismissed",
            Box::new(cancel_prompt_dismissed),
        ),
        (
            "Cancel an install Settings only follows",
            Box::new(cancelled_after_a_restart),
        ),
        (
            "Settings opened after the install failed",
            Box::new(|| {
                reopened_after(
                    "failed before",
                    vec![failed(SUMMARY, DROPPED)],
                    &["internet connection"],
                );
            }),
        ),
        (
            "Settings opened after the install was undone",
            Box::new(|| reopened_after("undone before", vec![undone(SUMMARY)], &["undid"])),
        ),
        (
            "Settings opened after a failure and a later success elsewhere",
            Box::new(|| {
                reopened_with_nothing_to_report(
                    "worked since",
                    vec![failed(SUMMARY, DROPPED), succeeded(SUMMARY)],
                );
            }),
        ),
        (
            "Settings opened over a snapd with no history",
            Box::new(|| reopened_with_nothing_to_report("no history", Vec::new())),
        ),
    ];
    let mut red = Vec::new();
    // INSTALL_FAULTS_ONLY=text runs the scenarios whose name has it, to repeat one.
    let only = std::env::var_os("INSTALL_FAULTS_ONLY")
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default();
    for (name, run) in scenarios {
        if !name.contains(&only) {
            continue;
        }
        if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_default();
            red.push(format!("{name}: {message}"));
        }
    }
    assert!(red.is_empty(), "\n{}", red.join("\n"));
}
