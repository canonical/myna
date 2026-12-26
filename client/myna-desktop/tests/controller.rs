//! Hermetic controller tests (no D-Bus / `IBus` / display).
//!
//! US1 (T011–T016) + T011a: the [`DesktopController`] drives committed
//! transcripts into the injector (commit-only, in order, each once), shows the
//! right indicator states, never captures audio outside a Press→Release window
//! (FR-004/SC-004), and surfaces acquire/stream errors as a clean `Error` state
//! without capturing. All boundaries are mocks; the session runs the *real*
//! `run_dictation` path over `FakeBackend` + a mock capture source, so the
//! capture-at-press / ready-gate reuse is exercised, not re-implemented.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use myna_audio::{AudioFormat, CaptureSource, ScriptedBackend, Step};
use myna_core::SessionConfig;
use myna_desktop::controller::{AutoStop, ChannelSink, Session, SessionRun};
use myna_desktop::indicator::IndicatorState;
use myna_desktop::indicator::mock::MockIndicator;
use myna_desktop::inject::Support;
use myna_desktop::inject::mock::{AcquireOutcome, MockInjector};
use myna_desktop::{DesktopController, DictationState, Live};
use myna_orchestrator::{
    Failure, FakeBackend, OrchestratorEvent, ScriptedTrigger, SessionOutcome, StopHandle,
    TriggerEdge, run_dictation,
};
use tokio::sync::Notify;
use tokio::sync::mpsc;

// ── Session-factory helpers ─────────────────────────────────────────────────

/// A session that emits a fixed `OrchestratorEvent` script and completes with
/// `outcome` (used where no `FakeBackend` fixture matches, e.g. no-speech).
fn events_session(
    events: Vec<OrchestratorEvent>,
    outcome: SessionOutcome,
) -> impl FnMut(mpsc::Sender<OrchestratorEvent>) -> (SessionRun, StopHandle) + Send {
    let mut slot = Some((events, outcome));
    move |tx: mpsc::Sender<OrchestratorEvent>| {
        let (events, outcome) = slot.take().expect("events_session is single-use");
        let stop = StopHandle::default();
        let run: SessionRun = Box::pin(async move {
            for e in events {
                drop(tx.send(e).await);
            }
            Ok(outcome)
        });
        (run, stop)
    }
}

fn build(
    edges: impl IntoIterator<Item = TriggerEdge>,
    injector: MockInjector,
    indicator: MockIndicator,
    session: impl myna_desktop::SessionFactory + 'static,
) -> DesktopController {
    DesktopController::builder()
        .trigger(ScriptedTrigger::new(edges))
        .injector(injector)
        .indicator(indicator)
        .session(session)
        .build()
}

/// The stop press ends the audio a tail later, and the indicator (which
/// plays the stop cue) leaves Recording only then, so the cue is not in the
/// recording.
#[tokio::test]
async fn the_stop_press_ends_capture_a_tail_later_and_the_cue_follows() {
    const TAIL: Duration = Duration::from_millis(200);
    let indicator = MockIndicator::new();
    let log = indicator.log();
    let seen = Arc::new(Mutex::new(None));
    let seen2 = Arc::clone(&seen);
    let session = move |tx: mpsc::Sender<OrchestratorEvent>| -> (SessionRun, StopHandle) {
        let stop = StopHandle::default();
        let (stop2, log, seen) = (stop.clone(), Arc::clone(&log), Arc::clone(&seen2));
        let started = std::time::Instant::now();
        let run: SessionRun = Box::pin(async move {
            tokio::time::sleep(TAIL / 2).await;
            let early =
                stop2.is_stopped() || log.lock().unwrap().contains(&IndicatorState::Finalizing);
            while !stop2.is_stopped() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            *seen.lock().unwrap() = Some((started.elapsed(), early));
            drop(tx.send(OrchestratorEvent::Done("hi".into())).await);
            Ok(SessionOutcome::Completed {
                transcript: "hi".into(),
            })
        });
        (run, stop)
    };
    let mut controller = DesktopController::builder()
        .trigger(ScriptedTrigger::new([
            TriggerEdge::Press,
            TriggerEdge::Release,
        ]))
        .injector(MockInjector::new())
        .indicator(indicator)
        .session(session)
        .stop_tail(TAIL)
        .build();
    controller.run().await;
    let (elapsed, early) = seen.lock().unwrap().take().expect("the session ended");
    assert!(elapsed >= TAIL, "stopped after {elapsed:?}");
    assert!(
        !early,
        "the stop or the Finalizing state (and its cue) came inside the tail"
    );
}

/// How long after the stop press the session is told to stop, with the
/// capture tap saying a sound was last heard at `voice(elapsed)` of the
/// capture clock, which starts at one second and ticks every 10 ms like
/// capture does. The cap is 400 ms and the quiet 100 ms.
async fn stopped_after(voice: impl Fn(Duration) -> Duration + Send + Sync + 'static) -> Duration {
    use myna_audio::AudioStats;
    let seen = Arc::new(Mutex::new(None));
    let seen2 = Arc::clone(&seen);
    let voice = Arc::new(voice);
    let session = move |tx: mpsc::Sender<OrchestratorEvent>| -> Session {
        let begun = std::time::Instant::now();
        let start = Duration::from_secs(1);
        let voice = Arc::clone(&voice);
        let (tap, stats) = tokio::sync::watch::channel(AudioStats {
            captured: start,
            last_sound: Some(voice(Duration::ZERO)),
            ..AudioStats::default()
        });
        let stop = StopHandle::default();
        let (stop2, seen) = (stop.clone(), Arc::clone(&seen2));
        let run: SessionRun = Box::pin(async move {
            while !stop2.is_stopped() {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let now = begun.elapsed();
                tap.send_modify(|s| {
                    *s = AudioStats {
                        captured: start + now,
                        last_sound: Some(voice(now)),
                        ..AudioStats::default()
                    }
                });
            }
            *seen.lock().unwrap() = Some(begun.elapsed());
            drop(tx.send(OrchestratorEvent::Done("hi".into())).await);
            Ok(SessionOutcome::Completed {
                transcript: "hi".into(),
            })
        });
        Session {
            run,
            stop,
            stats: Some(stats),
        }
    };
    let mut controller = DesktopController::builder()
        .trigger(ScriptedTrigger::new([
            TriggerEdge::Press,
            TriggerEdge::Release,
        ]))
        .injector(MockInjector::new())
        .indicator(MockIndicator::new())
        .session(session)
        .stop_tail(Duration::from_millis(400))
        .stop_quiet(Duration::from_millis(100))
        .build();
    controller.run().await;
    seen.lock().unwrap().take().expect("the session ended")
}

/// The input was already quiet at the press: nothing is left for a tail to
/// catch, so capture stops at once.
#[tokio::test]
async fn a_release_into_quiet_stops_capture_at_once() {
    let elapsed = stopped_after(|_| Duration::from_millis(700)).await;
    assert!(
        elapsed < Duration::from_millis(100),
        "stopped after {elapsed:?}"
    );
}

/// The voice is still going at the press and stops 150 ms later: capture
/// ends when 100 ms of quiet has followed, well short of the cap and not
/// before the voice has ended.
#[tokio::test]
async fn a_release_into_speech_waits_for_it_to_end_and_then_for_quiet() {
    let elapsed =
        stopped_after(|now| Duration::from_secs(1) + now.min(Duration::from_millis(150))).await;
    assert!(
        elapsed >= Duration::from_millis(250),
        "stopped after {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(380),
        "stopped after {elapsed:?}"
    );
}

/// The voice never stops: the cap ends capture.
#[tokio::test]
async fn a_release_into_endless_speech_stops_at_the_cap() {
    let elapsed = stopped_after(|now| Duration::from_secs(1) + now).await;
    assert!(
        elapsed >= Duration::from_millis(400),
        "stopped after {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(560),
        "stopped after {elapsed:?}"
    );
}

/// Regression (manual test report, 2026-07-31; found while fixing the
/// focus-loss bugs — confirmed present even in the pre-2026-07-31 code, so
/// independent of those fixes): a `Transcribing` liveness ping that lands in
/// the event channel just AFTER the Release edge has already moved the
/// controller into `Finalizing` must NOT clobber the indicator back to
/// `Recording`. Unlike `indicator_walks_recording_finalizing_hidden` (which
/// buffers `Transcribing` *before* the Release so it's drained first), this
/// session only sends `Transcribing` once it observes `stop.stop()` having
/// already fired — i.e. strictly after the controller has processed Release
/// and advanced to `Finalizing` — reproducing the real race against a live
/// whisper adapter, which was producing a spurious `finalizing → recording →
/// idle` flicker at the end of every utterance.
#[tokio::test]
async fn late_transcribing_event_after_release_does_not_reopen_recording() {
    let staged = |tx: mpsc::Sender<OrchestratorEvent>| -> (SessionRun, StopHandle) {
        drop(tx.try_send(OrchestratorEvent::Loading));
        drop(tx.try_send(OrchestratorEvent::Ready));
        let stop = StopHandle::default();
        let stop2 = stop.clone();
        let run: SessionRun = Box::pin(async move {
            // Wait for Release to actually land (stop.stop() called) before
            // sending Transcribing — this is the causal ordering that
            // guarantees `state` is already `Finalizing` by the time the
            // controller routes this event (see the test's doc comment).
            while !stop2.is_stopped() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            drop(tx.send(OrchestratorEvent::Transcribing).await);
            drop(tx.send(OrchestratorEvent::Final("hello".into())).await);
            drop(tx.send(OrchestratorEvent::Done("hello".into())).await);
            Ok(SessionOutcome::Completed {
                transcript: "hello".into(),
            })
        });
        (run, stop)
    };

    let indicator = MockIndicator::new();
    let log = indicator.log();
    let mut controller = build(
        [TriggerEdge::Press, TriggerEdge::Release],
        MockInjector::new(),
        indicator,
        staged,
    );
    controller.run().await;

    let mut seq: Vec<IndicatorState> = Vec::new();
    for s in log.lock().unwrap().iter() {
        if seq.last() != Some(s) {
            seq.push(s.clone());
        }
    }
    assert_eq!(
        seq,
        vec![
            IndicatorState::Recording,
            IndicatorState::Finalizing,
            IndicatorState::Hidden,
        ],
        "a Transcribing event arriving after Release must not reopen \
         Recording — got {seq:?} (expected a clean finalizing → hidden, no \
         flicker back to recording)"
    );
}

// ── US4 safety (T032/T033): focus-loss policy ──────────────────────────────

/// A session that pre-buffers `Final("first")` (committed before the focus
/// event) and, after stop, emits `Final("second")` + Done (the tail that must be
/// suppressed once focus is lost).
fn two_segment_focus_session(
    outcome: SessionOutcome,
) -> impl FnMut(mpsc::Sender<OrchestratorEvent>) -> (SessionRun, StopHandle) + Send {
    move |tx: mpsc::Sender<OrchestratorEvent>| {
        drop(tx.try_send(OrchestratorEvent::Loading));
        drop(tx.try_send(OrchestratorEvent::Ready));
        drop(tx.try_send(OrchestratorEvent::Final("first".into())));
        let stop = StopHandle::default();
        let stop2 = stop.clone();
        let outcome = outcome.clone();
        let run: SessionRun = Box::pin(async move {
            while !stop2.is_stopped() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            drop(tx.send(OrchestratorEvent::Final("second".into())).await);
            drop(
                tx.send(OrchestratorEvent::Done("first second".into()))
                    .await,
            );
            Ok(outcome)
        });
        (run, stop)
    }
}

#[tokio::test]
async fn focus_out_protection_holds_for_every_utterance() {
    // Regression (observed live on Wayland): `focus_events` used to be
    // single-consumer — utterance 1 took the stream, so utterances 2+ selected
    // on an empty one and focus-loss was ignored; a session started in a
    // terminal committed into a password field after a mid-session click
    // (FR-014/FR-022 violation). Every utterance must receive focus events.
    let injector = MockInjector::new().with_focus_event(myna_desktop::FocusEvent::FocusOut);
    let inject_log = injector.log();
    let mut controller = build(
        [TriggerEdge::Press, TriggerEdge::Press],
        injector,
        MockIndicator::new(),
        // Re-usable factory: each utterance buffers "first" and emits the tail
        // + Done only after stop (commit-on-finalize shape).
        two_segment_focus_session(SessionOutcome::Completed {
            transcript: "first second".into(),
        }),
    );
    controller.run().await;

    let log = inject_log.lock().unwrap();
    assert_eq!(log.acquires, 2, "both utterances ran");
    assert!(
        log.attempts() == 0,
        "focus-out must suppress commits in EVERY utterance, got {log:?}"
    );
    assert_eq!(controller.state(), DictationState::Idle);
}

#[tokio::test]
async fn target_gone_cancels_and_makes_no_further_commits() {
    // T033 / I9 / FR-022: the target window closes mid-session — discard the
    // uncommitted tail, cancel (restore the engine), and notify (Error state).
    let injector = MockInjector::new().with_focus_event(myna_desktop::FocusEvent::TargetGone);
    let inject_log = injector.log();
    let indicator = MockIndicator::new();
    let indicate_log = indicator.log();
    let mut controller = build(
        [TriggerEdge::Press],
        injector,
        indicator,
        two_segment_focus_session(SessionOutcome::Completed {
            transcript: "first second".into(),
        }),
    );
    controller.run().await;

    let log = inject_log.lock().unwrap();
    assert!(log.attempts() == 0, "nothing committed after target-gone");
    assert_eq!(
        log.releases, 1,
        "target-gone releases, restoring the engine once"
    );
    assert!(
        matches!(
            indicate_log.lock().unwrap().last(),
            Some(IndicatorState::Error { .. })
        ),
        "target-gone must notify"
    );
    assert_eq!(controller.state(), DictationState::Idle);
}

/// Focus leaves while the target is still being acquired, before the
/// controller holds a focus stream: `acquire` is all or nothing, so the
/// utterance must abort before it captures anything and say why.
#[tokio::test]
async fn focus_out_while_acquiring_commits_nothing() {
    let probe = Arc::new(Mutex::new(0usize));
    let injector =
        MockInjector::new().with_focus_event_during_acquire(myna_desktop::FocusEvent::FocusOut);
    let inject_log = injector.log();
    let indicator = MockIndicator::new();
    let indicate_log = indicator.log();

    let session_probe = Arc::clone(&probe);
    let session = move |_events: mpsc::Sender<OrchestratorEvent>| -> (SessionRun, StopHandle) {
        *session_probe.lock().unwrap() += 1; // must never happen
        (
            Box::pin(async { Ok(SessionOutcome::Aborted) }),
            StopHandle::default(),
        )
    };

    let mut controller = build([TriggerEdge::Press], injector, indicator, session);
    controller.run().await;

    assert_eq!(
        *probe.lock().unwrap(),
        0,
        "a lease lost while acquiring must abort before the microphone opens"
    );
    {
        let log = inject_log.lock().unwrap();
        assert!(
            log.attempts() == 0,
            "a FocusOut during acquire must suppress every commit, got {log:?}"
        );
        assert_eq!(
            log.releases, 0,
            "acquire rolled itself back; there is no target to release"
        );
    }
    assert_eq!(
        indicate_log.lock().unwrap().last(),
        Some(&IndicatorState::critical("Focus lost")),
        "the user is told the field stopped being theirs, not some raw error"
    );
    assert_eq!(controller.state(), DictationState::Idle);
}

/// A target that refuses a commit has lost its lease, and the controller must
/// believe it there and then: the preedit tail drawn by the same event must
/// not follow the text into the new surface. The lease dies mid-flight, so no
/// focus event could have reached the select loop ahead of the refusal.
#[tokio::test]
async fn a_commit_refused_mid_flight_suppresses_the_preedit_after_it() {
    let injector = MockInjector::new()
        .with_preedit_support()
        .with_focus_event_during_commit(myna_desktop::FocusEvent::FocusOut);
    let inject_log = injector.log();
    let mut controller = build_preedit(
        ReleaseLate(0, Duration::from_millis(100)),
        injector,
        MockIndicator::new(),
        events_session(
            vec![
                OrchestratorEvent::Final("hello".into()),
                // Flushes "hello" (refused), then would draw this tail.
                OrchestratorEvent::Unstable("hello wor".into()),
                OrchestratorEvent::Final("world".into()),
                OrchestratorEvent::Done("hello world".into()),
            ],
            SessionOutcome::Completed {
                transcript: "hello world".into(),
            },
        ),
    );
    controller.run().await;

    let log = inject_log.lock().unwrap();
    assert_eq!(
        (log.commits.as_slice(), log.refused.as_slice()),
        (&[][..], &["hello".to_string()][..]),
        "only the write that lost the lease was attempted, and it was refused"
    );
    assert!(
        log.preedits.is_empty(),
        "the preedit after a refused commit must not be drawn, got {:?}",
        log.preedits
    );
    assert_eq!(controller.state(), DictationState::Idle);
}

// ── Regression: FocusOut must resync the trigger's toggle parity ───────────
// (manual test report, 2026-07-31: "have to press the hotkey twice" to resume
// dictation after the target field lost focus.)

/// A toggle-tracking mock trigger mirroring the *real* `ControlTrigger`'s
/// press/release parity — unlike [`ScriptedTrigger`], which just replays a
/// fixed list of edges with no internal state, this tracks a `pressed` bit
/// that flips on every poke, exactly like the production control-socket
/// trigger. This is the seam needed to observe the "next poke
/// delivers a swallowed Release instead of Press" desync bug: `ScriptedTrigger`
/// has no parity to desync, so it can never catch this regression.
struct ToggleMockTrigger {
    pokes_remaining: usize,
    pressed: bool,
}

impl ToggleMockTrigger {
    fn new(pokes: usize) -> Self {
        Self {
            pokes_remaining: pokes,
            pressed: false,
        }
    }
}

#[async_trait::async_trait]
impl myna_orchestrator::Trigger for ToggleMockTrigger {
    async fn next_edge(&mut self) -> Option<TriggerEdge> {
        if self.pokes_remaining == 0 {
            return None;
        }
        self.pokes_remaining -= 1;
        self.pressed = !self.pressed;
        Some(if self.pressed {
            TriggerEdge::Press
        } else {
            TriggerEdge::Release
        })
    }

    async fn resync(&mut self) {
        self.pressed = false;
    }
}

#[tokio::test]
async fn focus_out_resyncs_trigger_so_the_very_next_poke_starts_a_new_utterance() {
    // Two physical pokes: the first starts utterance 1 (Press); FocusOut ends
    // it via `stop.stop()` without the controller ever reading a matching
    // edge off the trigger. Without the fix, the trigger's `pressed` bit is
    // left `true` from utterance 1's own Press, so poke 2 flips it to
    // `false` and delivers a `Release` — silently swallowed by the outer
    // idle-wait loop — and the trigger then runs out of scripted pokes
    // (`None`), ending the whole controller after only ONE utterance. With
    // the fix (`trigger.resync()` called on FocusOut), poke 2 correctly
    // delivers a fresh `Press`, and utterance 2 runs.
    let trigger = ToggleMockTrigger::new(2);
    let injector = MockInjector::new().with_focus_event(myna_desktop::FocusEvent::FocusOut);
    let inject_log = injector.log();
    let mut controller = DesktopController::builder()
        .trigger(trigger)
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(two_segment_focus_session(SessionOutcome::Completed {
            transcript: "first second".into(),
        }))
        .build();
    controller.run().await;

    let log = inject_log.lock().unwrap();
    assert_eq!(
        log.acquires, 2,
        "both utterances must run — the second poke must deliver a real \
         Press, not a stray Release silently swallowed while idle (got {} \
         acquire(s))",
        log.acquires
    );
}

// ── Regression: a hard failure must resync the toggle's parity ──────────────
// (manual test report: after `myna.toggle` starts an utterance that then fails,
// the trigger is left "pressed" with no matching Release consumed, so the next
// toggle delivers a swallowed Release — the user needs TWO toggles to restart.)
//
// `ToggleMockTrigger` cannot catch this for FAILING *sessions*: it queues every
// poke eagerly, so the first utterance's select loop swallows the pending
// "Release" as its own graceful stop, masking the desync. [`ToggleFailureTrigger`]
// instead blocks while an utterance's select loop runs (no poke arrives until
// the controller is back at Idle) and only then delivers the restart poke — the
// real control-socket ordering — so the edge that comes out depends purely on
// whether the failure resynced `pressed`. It is used only for utterances that
// actually reach the select loop (a run `Failed` / `Err`); a pre-capture acquire
// failure returns before the select loop, so it uses plain `ToggleMockTrigger`.

/// A toggle-trigger mock faithful to the control-socket ordering for a session
/// that fails while running: the start poke (Press) is consumed, then the
/// select loop's poll blocks (no poke arrives until the controller is back at
/// Idle — the next toggle happens *after* the failing utterance ended), and the
/// final poll at Idle is the restart poke. It flips `pressed` like the real
/// toggle, so `resync()` makes the restart a fresh `Press`; without a resync it
/// comes out as a `Release`, which the Idle loop silently swallows.
struct ToggleFailureTrigger {
    /// 0 = start poke pending, 1 = utterance running, 2 = restart poke ready,
    /// 3 = exhausted.
    phase: u8,
    pressed: bool,
}

impl ToggleFailureTrigger {
    fn new() -> Self {
        Self {
            phase: 0,
            pressed: false,
        }
    }
}

#[async_trait::async_trait]
impl myna_orchestrator::Trigger for ToggleFailureTrigger {
    async fn next_edge(&mut self) -> Option<TriggerEdge> {
        match self.phase {
            // The start poke: Press.
            0 => {
                self.phase = 1;
                self.pressed = true;
                Some(TriggerEdge::Press)
            }
            // The utterance is running: no poke arrives yet (the user has
            // not pressed again), so block — the session's result branch
            // wins the select. The next poll happens back at Idle.
            1 => {
                self.phase = 2;
                std::future::pending::<()>().await;
                None
            }
            // The restart poke at Idle: flips exactly like the real toggle.
            // A resynced failure ends with `pressed == false`, so this
            // reads as a fresh Press; otherwise it reads as a Release,
            // which the Idle loop swallows.
            2 => {
                self.phase = 3;
                self.pressed = !self.pressed;
                Some(if self.pressed {
                    TriggerEdge::Press
                } else {
                    TriggerEdge::Release
                })
            }
            _ => None,
        }
    }

    async fn resync(&mut self) {
        self.pressed = false;
    }

    async fn discard_pending(&mut self) {}
}

/// Run the controller over a toggle-failure trigger and a session factory that
/// fails every utterance; assert the SECOND poke still starts a new utterance
/// (i.e. the failure resynced the trigger).
async fn assert_failed_utterance_resyncs_trigger(
    session: impl myna_desktop::SessionFactory + 'static,
) {
    let injector = MockInjector::new();
    let inject_log = injector.log();
    let mut controller = DesktopController::builder()
        .trigger(ToggleFailureTrigger::new())
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(session)
        .build();
    controller.run().await;

    let log = inject_log.lock().unwrap();
    assert_eq!(
        log.acquires, 2,
        "both utterances must run — the failing utterance must have resynced \
         the trigger so the second poke is a fresh Press, not a stray Release \
         silently swallowed while idle (got {} acquire(s))",
        log.acquires
    );
}

/// A session factory that fails every utterance with a `Failed` outcome.
fn failing_session()
-> impl FnMut(mpsc::Sender<OrchestratorEvent>) -> (SessionRun, StopHandle) + Send {
    move |_events: mpsc::Sender<OrchestratorEvent>| {
        let run: SessionRun = Box::pin(async {
            Ok(SessionOutcome::Failed {
                code: "decode_failed".into(),
                failure: Failure::new("Transcription failed", "boom"),
            })
        });
        (run, StopHandle::default())
    }
}

#[tokio::test]
async fn backend_error_resyncs_trigger_so_the_very_next_poke_restarts() {
    let session = move |_events: mpsc::Sender<OrchestratorEvent>| -> (SessionRun, StopHandle) {
        let run: SessionRun = Box::pin(async {
            Err(myna_orchestrator::BackendError::Connect(
                "backend gone".into(),
            ))
        });
        (run, StopHandle::default())
    };
    assert_failed_utterance_resyncs_trigger(session).await;
}

#[tokio::test]
async fn acquire_failure_resyncs_trigger_so_the_very_next_poke_restarts() {
    // A pre-capture acquire failure returns before the select loop, so the
    // second poke is not consumed by the failing utterance — the eager
    // `ToggleMockTrigger` is the faithful model here.
    let injector = MockInjector::new().with_acquire(AcquireOutcome::NoTarget);
    let inject_log = injector.log();
    let mut controller = DesktopController::builder()
        .trigger(ToggleMockTrigger::new(2))
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(failing_session())
        .build();
    controller.run().await;

    let log = inject_log.lock().unwrap();
    assert_eq!(
        log.acquires, 2,
        "the acquire failure must have resynced the trigger so the second poke \
         attempts a fresh utterance (got {} acquire(s))",
        log.acquires
    );
}

// ── R9 streaming preedit (opt-in): Unstable → preedit, never committed ──────

/// Build a controller with the preedit opt-in switched on (the `build` helper
/// covers the commit-only default).
fn build_preedit(
    trigger: impl myna_orchestrator::Trigger + 'static,
    injector: MockInjector,
    indicator: MockIndicator,
    session: impl myna_desktop::SessionFactory + 'static,
) -> DesktopController {
    DesktopController::builder()
        .trigger(trigger)
        .injector(injector)
        .indicator(indicator)
        .session(session)
        .preedit(true)
        .build()
}

/// The preedit opt-in follows a setting the user can change while the daemon
/// runs, so it is read per event, not captured at startup. Switching it on
/// mid-utterance has to reach the *next* hypothesis: anything coarser (per
/// press, per process) is a restart wearing a different name.
#[tokio::test]
async fn a_live_preedit_switch_reaches_the_next_hypothesis() {
    let injector = MockInjector::new().with_preedit_support();
    let inject_log = injector.log();
    let preedit = Live::new(false);

    let mut slot = Some(preedit.clone());
    let session = move |tx: mpsc::Sender<OrchestratorEvent>| {
        let switch = slot.take().expect("single-use session");
        let run: SessionRun = Box::pin(async move {
            drop(tx.send(OrchestratorEvent::Unstable("before".into())).await);
            // A small sleep lets the controller's select poll `events_rx` and
            // route "before" (with preedit=false) before the switch flips.
            // `yield_now` is not sufficient without `biased` because the
            // select may re-poll `run` before `events_rx`.
            tokio::time::sleep(Duration::from_millis(10)).await;
            switch.set(true);
            drop(tx.send(OrchestratorEvent::Unstable("after".into())).await);
            drop(tx.send(OrchestratorEvent::Final("after".into())).await);
            drop(tx.send(OrchestratorEvent::Done("after".into())).await);
            Ok(SessionOutcome::Completed {
                transcript: "after".into(),
            })
        });
        (run, StopHandle::default())
    };

    let mut controller = DesktopController::builder()
        .trigger(ScriptedTrigger::new([
            TriggerEdge::Press,
            TriggerEdge::Release,
        ]))
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(session)
        .preedit(preedit)
        .build();
    controller.run().await;

    let log = inject_log.lock().unwrap();
    assert_eq!(
        log.preedits,
        vec!["after"],
        "the hypothesis before the switch must not be shown, the one after must be"
    );
    assert_eq!(log.commits, vec!["after"], "commits are unaffected");
    assert_eq!(controller.state(), DictationState::Idle);
}

/// A session that sends `before`, then hears voice on a tapped microphone,
/// then sends `after`, as hypotheses; the preedit drawn is what shows.
async fn preedits_around_the_first_voice(before: &str, after: &str) -> Vec<String> {
    let injector = MockInjector::new().with_preedit_support();
    let inject_log = injector.log();
    let (tap, stats) = tokio::sync::watch::channel(myna_audio::AudioStats::default());
    let (before, after) = (before.to_owned(), after.to_owned());
    let mut slot = Some(stats);
    let session = move |tx: mpsc::Sender<OrchestratorEvent>| {
        let stats = slot.take().expect("single-use session");
        let (tap, before, after) = (tap.clone(), before.clone(), after.clone());
        let run: SessionRun = Box::pin(async move {
            drop(tx.send(OrchestratorEvent::Unstable(before)).await);
            tokio::time::sleep(Duration::from_millis(20)).await;
            tap.send_modify(|s| {
                s.last_voice = Some(Duration::from_millis(900));
                s.last_speech = s.last_voice;
            });
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(tx.send(OrchestratorEvent::Unstable(after)).await);
            drop(tx.send(OrchestratorEvent::Final("done".into())).await);
            drop(tx.send(OrchestratorEvent::Done("done".into())).await);
            Ok(SessionOutcome::Completed {
                transcript: "done".into(),
            })
        });
        Session {
            run,
            stop: StopHandle::default(),
            stats: Some(stats),
        }
    };
    let mut controller = build_preedit(
        ScriptedTrigger::new([TriggerEdge::Press, TriggerEdge::Release]),
        injector,
        MockIndicator::new(),
        session,
    );
    controller.run().await;
    inject_log.lock().unwrap().preedits.clone()
}

/// A model hears "Mm." in the quiet room before the first word. Nobody has
/// spoken, so no draft shows; one drawn after voice was heard does.
#[tokio::test]
async fn a_lone_interjection_before_any_voice_is_not_a_draft() {
    assert_eq!(
        preedits_around_the_first_voice("Mm.", "Mm.").await,
        vec!["Mm."],
        "only the one after the voice"
    );
}

/// A quiet first words the voice tap misses is still drafted: two words, or
/// a spaceless phrase, are not room noise.
#[tokio::test]
async fn words_before_any_voice_are_a_draft() {
    assert_eq!(
        preedits_around_the_first_voice("good morning", "good morning all").await,
        vec!["good morning", "good morning all"]
    );
    assert_eq!(
        preedits_around_the_first_voice(
            "\u{4f60}\u{597d}\u{4e16}\u{754c}",
            "\u{4f60}\u{597d}\u{4e16}\u{754c}\u{3002}"
        )
        .await,
        vec![
            "\u{4f60}\u{597d}\u{4e16}\u{754c}",
            "\u{4f60}\u{597d}\u{4e16}\u{754c}\u{3002}"
        ]
    );
    assert_eq!(
        preedits_around_the_first_voice("\u{55ef}\u{3002}", "\u{4f60}\u{597d}").await,
        vec!["\u{4f60}\u{597d}"]
    );
}

/// D4: where the backend cannot recognise a secure field, the controller
/// dictates anyway. A secure field it cannot see gets the text.
#[tokio::test]
async fn a_backend_blind_to_secure_fields_is_dictated_into() {
    let injector = MockInjector::new().with_secure_field_detection(Support::Unknown);
    let field = injector.field();
    field.set_secure(true);
    let mut controller = build(
        [TriggerEdge::Press, TriggerEdge::Release],
        injector,
        MockIndicator::new(),
        events_session(
            vec![
                OrchestratorEvent::Final("hello".into()),
                OrchestratorEvent::Done("hello".into()),
            ],
            SessionOutcome::Completed {
                transcript: "hello".into(),
            },
        ),
    );
    controller.run().await;

    assert_eq!(field.text(), "hello");
}

// ── Auto-stop (toggle sessions end themselves) and input quality ─────────────

/// A session over a scripted capture that hands the controller the stats tap,
/// the way the daemon's factory does.
fn observed_session(
    steps: impl Fn() -> Vec<Step> + Send + 'static,
) -> impl FnMut(mpsc::Sender<OrchestratorEvent>) -> Session + Send {
    move |events: mpsc::Sender<OrchestratorEvent>| {
        let backend = FakeBackend::commit_drain();
        let source = CaptureSource::builder(AudioFormat::default())
            .backend(Box::new(ScriptedBackend::new(steps())))
            .build();
        let stop = source.stop_handle();
        let stats = source.stats();
        let run: SessionRun = Box::pin(async move {
            let mut sink = ChannelSink(events);
            run_dictation(&backend, SessionConfig::default(), source, &mut sink).await
        });
        Session {
            run,
            stop,
            stats: Some(stats),
        }
    }
}

/// What a toggle trigger does after its Press.
enum Then {
    /// A second poke after this long: the user ending the session.
    ReleaseAfter(Duration),
    /// Nothing, until the controller resyncs parity (an end it decided on
    /// its own); then the trigger runs out, ending the controller.
    WaitForResync,
    /// The Release was delivered; the next poll ends the controller.
    Exhausted,
}

/// A toggle trigger faithful to the control socket: one Press, then either a
/// timed Release or silence until the controller resyncs it. Cancellation
/// safe like the real ones: the controller's select loop drops and recreates
/// the `next_edge` future on every other event, so the deadline is fixed at
/// the first call and the resync wait is a re-checkable flag.
struct ProbeTrigger {
    pressed: bool,
    then: Then,
    release_at: Option<tokio::time::Instant>,
    resynced: Arc<std::sync::atomic::AtomicBool>,
    notify: Arc<Notify>,
}

impl ProbeTrigger {
    fn new(then: Then) -> Self {
        Self {
            pressed: false,
            then,
            release_at: None,
            resynced: Arc::default(),
            notify: Arc::default(),
        }
    }

    fn resynced(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.resynced)
    }
}

#[async_trait::async_trait]
impl myna_orchestrator::Trigger for ProbeTrigger {
    async fn next_edge(&mut self) -> Option<TriggerEdge> {
        if !self.pressed {
            self.pressed = true;
            return Some(TriggerEdge::Press);
        }
        match self.then {
            Then::ReleaseAfter(delay) => {
                let at = *self
                    .release_at
                    .get_or_insert_with(|| tokio::time::Instant::now() + delay);
                tokio::time::sleep_until(at).await;
                self.then = Then::Exhausted;
                Some(TriggerEdge::Release)
            }
            Then::WaitForResync => {
                while !self.resynced.load(std::sync::atomic::Ordering::SeqCst) {
                    self.notify.notified().await;
                }
                None
            }
            Then::Exhausted => None,
        }
    }

    async fn resync(&mut self) {
        self.resynced
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.notify.notify_one();
    }
}

async fn run_toggle(
    then: Then,
    policy: AutoStop,
    steps: impl Fn() -> Vec<Step> + Send + 'static,
) -> (
    Arc<Mutex<myna_desktop::inject::mock::InjectorLog>>,
    Arc<Mutex<Vec<IndicatorState>>>,
    Arc<std::sync::atomic::AtomicBool>,
    DictationState,
) {
    let trigger = ProbeTrigger::new(then);
    let resynced = trigger.resynced();
    let injector = MockInjector::new();
    let inject_log = injector.log();
    let indicator = MockIndicator::new();
    let states = indicator.log();
    let mut controller = DesktopController::builder()
        .trigger(trigger)
        .injector(injector)
        .indicator(indicator)
        .session(observed_session(steps))
        .auto_stop(policy)
        .build();
    tokio::time::timeout(Duration::from_secs(10), controller.run())
        .await
        .expect("the controller must come back to idle on its own");
    (inject_log, states, resynced, controller.state())
}

#[tokio::test]
async fn an_offset_microphone_still_ends_itself_after_the_silence_timeout() {
    // Issue #64: a -13 dBFS DC offset read as endless voice, so the session
    // ran until the user stopped it. The offset is published for Diagnostics.
    let offset = || {
        vec![
            Step::Bytes(
                std::iter::repeat_n((-7168i16).to_le_bytes(), 16_000)
                    .flatten()
                    .collect(),
            ),
            Step::Wait(Duration::from_secs(30)),
        ]
    };
    let trigger = ProbeTrigger::new(Then::WaitForResync);
    let indicator = MockIndicator::new();
    let levels = indicator.input_levels();
    let mut controller = DesktopController::builder()
        .trigger(trigger)
        .injector(MockInjector::new())
        .indicator(indicator)
        .session(observed_session(offset))
        .auto_stop(AutoStop::toggle(Duration::from_millis(500)))
        .build();
    tokio::time::timeout(Duration::from_secs(10), controller.run())
        .await
        .expect("the silence timeout must end the session despite the offset");

    let levels = levels.lock().unwrap();
    assert_eq!(levels.len(), 1);
    assert!((levels[0].offset + 0.21875).abs() < 1e-6, "{:?}", levels[0]);
    assert_eq!(levels[0].speech_level, 0.0);
}

#[tokio::test]
async fn a_machine_that_sleeps_under_a_dictation_ends_it() {
    // A suspend under a live utterance leaves capture in an unknown state: the
    // session is finalised as if stopped and the controller is ready for the next.
    let sleeps = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let looks = Arc::clone(&sleeps);
    let trigger = ProbeTrigger::new(Then::WaitForResync);
    let mut controller = DesktopController::builder()
        .trigger(trigger)
        .injector(MockInjector::new())
        .indicator(MockIndicator::new())
        .session(observed_session(|| {
            vec![
                Step::Bytes(level(1638, 500)),
                Step::Wait(Duration::from_secs(30)),
            ]
        }))
        .skew(move || {
            // The first looks see the machine awake; then it has slept 60 s.
            let seen = looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Duration::from_secs(if seen < 2 { 0 } else { 60 })
        })
        .build();
    tokio::time::timeout(Duration::from_secs(10), controller.run())
        .await
        .expect("the sleep must end the session");

    assert_eq!(controller.state(), DictationState::Idle);
    assert!(sleeps.load(std::sync::atomic::Ordering::SeqCst) >= 3);
}

/// `ms` of signal at a steady `amplitude`, alternating sign each sample: a
/// constant would be an offset, which the voice tap's high-pass reads as
/// silence.
fn level(amplitude: i16, ms: usize) -> Vec<u8> {
    (0..16 * ms)
        .flat_map(|n| (if n % 2 == 0 { amplitude } else { -amplitude }).to_le_bytes())
        .collect()
}

#[tokio::test]
async fn a_noisy_input_raises_the_noise_notice_when_the_session_completes() {
    // -34 dBFS of steady noise under -26 dBFS of "speech": text comes out,
    // and the user is told why it is worse than it should be.
    let (inject_log, states, _resynced, _state) = run_toggle(
        Then::ReleaseAfter(Duration::from_millis(300)),
        AutoStop::off(),
        || {
            vec![
                Step::Bytes(level(655, 500)),
                Step::Bytes(level(1638, 500)),
                Step::Wait(Duration::from_secs(30)),
            ]
        },
    )
    .await;

    assert_ne!(inject_log.lock().unwrap().commits, <[String; 0]>::default());
    assert_eq!(
        states.lock().unwrap().last(),
        Some(&IndicatorState::recoverable("Background noise is high"))
    );
}

// ── A capture fault mid-utterance: the text, then the device ─────────────────
// (audio review C2/A4, 2026-09-18: the audio already captured is transcribed
// and inserted, and only then is the device failure raised. The HUD must never
// claim a clean completion on the way.)

/// The indicator timeline with consecutive repeats collapsed: a state
/// published twice in a row is one transition to the user.
fn transitions(states: &[IndicatorState]) -> Vec<IndicatorState> {
    let mut out: Vec<IndicatorState> = Vec::new();
    for state in states {
        if out.last() != Some(state) {
            out.push(state.clone());
        }
    }
    out
}

/// One utterance whose capture faults after audio was accepted: the
/// orchestrator finishes it with what it had, then fails with the device.
async fn salvaged_utterance(
    transcript: &str,
) -> (
    Arc<Mutex<myna_desktop::inject::mock::InjectorLog>>,
    Vec<IndicatorState>,
    DictationState,
) {
    let lost = Failure::new(
        "Some audio lost",
        "some audio was lost: audio device unavailable: mic unplugged",
    );
    let injector = MockInjector::new();
    let inject_log = injector.log();
    let indicator = MockIndicator::new();
    let states = indicator.log();
    let mut events = vec![
        OrchestratorEvent::Ready,
        OrchestratorEvent::CaptureLost {
            fault: lost.clone(),
        },
    ];
    if !transcript.is_empty() {
        events.push(OrchestratorEvent::Final(transcript.into()));
    }
    events.push(OrchestratorEvent::Done(transcript.into()));
    events.push(OrchestratorEvent::Error {
        code: "capture_failed".into(),
        failure: lost.clone(),
    });
    let mut controller = DesktopController::builder()
        .trigger(ProbeTrigger::new(Then::WaitForResync))
        .injector(injector)
        .indicator(indicator)
        .session(events_session(
            events,
            SessionOutcome::Failed {
                code: "capture_failed".into(),
                failure: lost,
            },
        ))
        .build();
    tokio::time::timeout(Duration::from_secs(10), controller.run())
        .await
        .expect("the controller must come back to idle on its own");
    let seen = transitions(&states.lock().unwrap());
    (inject_log, seen, controller.state())
}

#[tokio::test]
async fn a_salvaged_capture_fault_inserts_the_text_then_reports_the_device() {
    let (inject_log, states, state) = salvaged_utterance("what I had already said").await;

    assert_eq!(
        inject_log.lock().unwrap().commits,
        vec!["what I had already said"],
        "the audio captured before the fault was transcribed and must be inserted",
    );
    // Listening, then finishing (the fault ends capture, not the utterance),
    // then the failure. Never Hidden: a completed look, however brief, claims
    // a clean dictation this one did not have.
    assert_eq!(
        states,
        vec![
            IndicatorState::Recording,
            IndicatorState::Finalizing,
            IndicatorState::critical("Some audio lost"),
        ],
    );
    assert_eq!(state, DictationState::Idle);
}

#[tokio::test]
async fn a_salvage_that_transcribed_nothing_still_reports_the_device() {
    // "No speech detected" would blame the user for a microphone that died.
    let (inject_log, states, _state) = salvaged_utterance("").await;

    assert_eq!(inject_log.lock().unwrap().attempts(), 0);
    assert_eq!(
        states.last(),
        Some(&IndicatorState::critical("Some audio lost")),
    );
    assert!(
        !states.iter().any(|s| matches!(
            s,
            IndicatorState::Error {
                recoverable: true,
                ..
            }
        )),
        "{states:?}",
    );
}

// ── A model connected after login is a notice, not an error ─────────────────

#[tokio::test]
async fn a_model_connected_after_login_is_a_notice_not_an_error() {
    use myna_orchestrator::BackendError;
    use myna_orchestrator::backend::share::{ResolveError, Unusable};

    let indicator = MockIndicator::new();
    let indicate_log = indicator.log();
    let last_errors = indicator.last_errors();
    let session = |_events: mpsc::Sender<OrchestratorEvent>| -> (SessionRun, StopHandle) {
        let run: SessionRun = Box::pin(async {
            Err(BackendError::Resolve(ResolveError::NotConnected(
                Unusable {
                    unmounted: 1,
                    ..Unusable::default()
                },
            )))
        });
        (run, StopHandle::default())
    };
    let mut controller = build(
        [TriggerEdge::Press, TriggerEdge::Release],
        MockInjector::new(),
        indicator,
        session,
    );
    controller.run().await;

    assert_eq!(
        indicate_log.lock().unwrap().last(),
        Some(&IndicatorState::recoverable(
            "Model connected. Retry shortly"
        ))
    );
    assert!(last_errors.lock().unwrap().is_empty(), "nothing failed");
    assert_eq!(controller.state(), DictationState::Idle);
}

// ── Backend warnings ─────────────────────────────────────────────────────────

/// One scripted session per utterance, in order.
fn scripted_sessions(
    scripts: Vec<(Vec<OrchestratorEvent>, SessionOutcome)>,
) -> impl FnMut(mpsc::Sender<OrchestratorEvent>) -> (SessionRun, StopHandle) + Send {
    let mut scripts = scripts.into_iter();
    move |tx: mpsc::Sender<OrchestratorEvent>| {
        let (events, outcome) = scripts.next().expect("one script per utterance");
        let run: SessionRun = Box::pin(async move {
            for e in events {
                drop(tx.send(e).await);
            }
            Ok(outcome)
        });
        (run, StopHandle::default())
    }
}

fn gpu_warning() -> OrchestratorEvent {
    OrchestratorEvent::Warning {
        code: Some(myna_core::WARNING_GPU_UNAVAILABLE.into()),
        notice: Failure::new(
            "Using the CPU: GPU unavailable",
            "The NVIDIA GPU could not be used",
        ),
    }
}

fn warned_utterance(text: &str) -> (Vec<OrchestratorEvent>, SessionOutcome) {
    let mut events = vec![OrchestratorEvent::Ready, gpu_warning()];
    if !text.is_empty() {
        events.push(OrchestratorEvent::Final(text.into()));
    }
    events.push(OrchestratorEvent::Done(text.into()));
    (
        events,
        SessionOutcome::Completed {
            transcript: text.into(),
        },
    )
}

async fn run_utterances(
    scripts: Vec<(Vec<OrchestratorEvent>, SessionOutcome)>,
) -> Vec<IndicatorState> {
    let edges = (0..scripts.len()).flat_map(|_| [TriggerEdge::Press, TriggerEdge::Release]);
    let indicator = MockIndicator::new();
    let log = indicator.log();
    let mut controller = build(
        edges,
        MockInjector::new(),
        indicator,
        scripted_sessions(scripts),
    );
    controller.run().await;
    let states = log.lock().unwrap();
    states.clone()
}

#[tokio::test]
async fn a_backend_warning_is_shown_once_when_its_utterance_completes() {
    let states = run_utterances(vec![warned_utterance("one"), warned_utterance("two")]).await;

    // Done and the completed outcome both publish the completion (C11); the
    // indicator dedups the repeat, so count shows, not publishes.
    let mut shown = states.clone();
    shown.dedup();
    let notice = IndicatorState::recoverable("Using the CPU: GPU unavailable");
    assert_eq!(
        shown.iter().filter(|s| **s == notice).count(),
        1,
        "{states:?}"
    );
    assert_eq!(states.last(), Some(&IndicatorState::Hidden), "{states:?}");
}

async fn published_backend_warnings(
    scripts: Vec<(Vec<OrchestratorEvent>, SessionOutcome)>,
) -> Vec<String> {
    let edges = (0..scripts.len()).flat_map(|_| [TriggerEdge::Press, TriggerEdge::Release]);
    let indicator = MockIndicator::new();
    let warnings = indicator.backend_warnings();
    let mut controller = build(
        edges,
        MockInjector::new(),
        indicator,
        scripted_sessions(scripts),
    );
    controller.run().await;
    let published = warnings.lock().unwrap();
    published.clone()
}

fn clean_utterance(text: &str) -> (Vec<OrchestratorEvent>, SessionOutcome) {
    (
        vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::Final(text.into()),
            OrchestratorEvent::Done(text.into()),
        ],
        SessionOutcome::Completed {
            transcript: text.into(),
        },
    )
}

#[tokio::test]
async fn every_session_that_reaches_the_model_publishes_how_it_served() {
    let published = published_backend_warnings(vec![
        warned_utterance("one"),
        warned_utterance("two"),
        clean_utterance("three"),
    ])
    .await;

    // The notice is shown once per run; the published condition is not
    // deduplicated, so Diagnostics reads the last session's, whatever came
    // before.
    assert_eq!(
        published,
        [
            "Using the CPU: GPU unavailable",
            "Using the CPU: GPU unavailable",
            "",
        ]
    );
}

#[tokio::test]
async fn a_language_the_model_cannot_follow_is_told_every_time_instead_of_no_speech() {
    let notice = "Parakeet cannot follow Korean. Choose Whisper for it in Myna Settings.";
    let silent = || {
        (
            vec![
                OrchestratorEvent::Ready,
                OrchestratorEvent::Warning {
                    code: Some(myna_core::WARNING_UNSUPPORTED_LANGUAGE.into()),
                    notice: Failure::new(notice, notice),
                },
                OrchestratorEvent::Done(String::new()),
            ],
            SessionOutcome::Completed {
                transcript: String::new(),
            },
        )
    };
    let states = run_utterances(vec![silent(), silent()]).await;
    let shown = IndicatorState::recoverable(notice);
    assert_eq!(
        states.iter().filter(|s| **s == shown).count(),
        2,
        "{states:?}"
    );
    assert!(
        !states.contains(&IndicatorState::recoverable("No speech detected")),
        "{states:?}"
    );

    let published = published_backend_warnings(vec![silent()]).await;
    assert_eq!(published, [notice]);
}

#[tokio::test]
async fn a_session_that_never_reached_the_model_publishes_nothing() {
    let published = published_backend_warnings(vec![
        warned_utterance("one"),
        (vec![], SessionOutcome::Aborted),
    ])
    .await;

    assert_eq!(published, ["Using the CPU: GPU unavailable"]);
}

// ── Held text: a graph processes it before it reaches the field ──────────────

/// Presses, and releases after the delay: with one long enough the session's
/// events all arrive while the key is held, as they do mid-dictation.
struct ReleaseLate(u8, Duration);

#[async_trait::async_trait]
impl myna_orchestrator::Trigger for ReleaseLate {
    async fn next_edge(&mut self) -> Option<TriggerEdge> {
        self.0 += 1;
        match self.0 {
            1 => Some(TriggerEdge::Press),
            2 => {
                if !self.1.is_zero() {
                    tokio::time::sleep(self.1).await;
                }
                Some(TriggerEdge::Release)
            }
            _ => None,
        }
    }
}

/// Upper-cases what it is given, holds text while `.0`, and keeps how each
/// dictation ended.
struct Shout(bool, Endings);

type Endings = Arc<Mutex<Vec<(myna_settings::history::Outcome, String)>>>;

#[async_trait::async_trait]
impl myna_desktop::process::pipeline::Processor for Shout {
    fn holds(&self) -> bool {
        self.0
    }
    async fn process(&mut self, text: String) -> String {
        text.to_uppercase()
    }
    fn passed(&mut self, text: &str) {
        let passed = myna_settings::history::Outcome::Typed;
        self.1
            .lock()
            .unwrap()
            .push((passed, format!("passed {text}")));
    }
    async fn finished(&mut self, ending: myna_settings::history::Outcome, unprocessed: &str) {
        self.1.lock().unwrap().push((ending, unprocessed.into()));
    }
}

/// A processor whose steps take back a spoken "scratch that", and which
/// keeps each piece it was handed.
struct Retracts(Arc<Mutex<Vec<(String, String)>>>);

#[async_trait::async_trait]
impl myna_desktop::process::pipeline::Processor for Retracts {
    fn holds(&self) -> bool {
        true
    }
    async fn process(&mut self, text: String) -> String {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let kept = myna_core::retraction::keep(&tokens);
        let answer = tokens
            .iter()
            .zip(kept)
            .filter_map(|(t, k)| k.then_some(*t))
            .collect::<Vec<_>>()
            .join(" ");
        self.0.lock().unwrap().push((text, answer.clone()));
        answer
    }
}

/// Records every draft it is asked to show.
#[derive(Clone, Default)]
struct Drafts(Arc<Mutex<Vec<(String, String)>>>);

#[async_trait::async_trait]
impl myna_desktop::hold::DraftView for Drafts {
    async fn show(&mut self, stable: &str, tail: &str) {
        self.0.lock().unwrap().push((stable.into(), tail.into()));
    }
}

fn held_dictation(outcome: SessionOutcome, holds: bool) -> (Vec<String>, Vec<(String, String)>) {
    held_dictation_ending(outcome, holds, Endings::default())
}

fn held_dictation_ending(
    outcome: SessionOutcome,
    holds: bool,
    endings: Endings,
) -> (Vec<String>, Vec<(String, String)>) {
    held_dictation_released(outcome, holds, endings, Duration::from_millis(100))
}

/// The dictation of [`held_dictation`], its key released after `released`.
fn held_dictation_released(
    outcome: SessionOutcome,
    holds: bool,
    endings: Endings,
    released: Duration,
) -> (Vec<String>, Vec<(String, String)>) {
    let injector = MockInjector::new();
    let inject_log = injector.log();
    let drafts = Drafts::default();
    let events = vec![
        OrchestratorEvent::Final("One. Two.".into()),
        OrchestratorEvent::Unstable("Thr".into()),
        OrchestratorEvent::Final(" Three. Fo".into()),
        OrchestratorEvent::Transcribing,
    ];
    let mut controller = DesktopController::builder()
        .trigger(ReleaseLate(0, released))
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(events_session(events, outcome))
        .processor(Shout(holds, endings))
        .draft(drafts.clone())
        .build();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(controller.run());
    let commits = inject_log.lock().unwrap().commits.clone();
    let shown = drafts.0.lock().unwrap().clone();
    (commits, shown)
}

#[test]
fn a_retraction_reaches_the_sentence_it_takes_back_across_the_hold() {
    retraction_across_the_hold(
        vec![
            OrchestratorEvent::Final("It shapes in plugins bad.".into()),
            OrchestratorEvent::Unstable("Sor".into()),
            OrchestratorEvent::Final(" Sorry scratch that. It's".into()),
            OrchestratorEvent::Unstable("in".into()),
            OrchestratorEvent::Final(" in plugins good.".into()),
            OrchestratorEvent::Unstable("The".into()),
            OrchestratorEvent::Final(" Then more.".into()),
            OrchestratorEvent::Transcribing,
        ],
        "It shapes in plugins bad. Sorry scratch that.",
    );
}

#[test]
fn a_lead_in_sentence_before_the_cue_is_held_and_retracted_with_it() {
    retraction_across_the_hold(
        vec![
            OrchestratorEvent::Final("It ships in plugins bad.".into()),
            OrchestratorEvent::Unstable("Sor".into()),
            OrchestratorEvent::Final(" Sorry.".into()),
            OrchestratorEvent::Unstable("Scr".into()),
            OrchestratorEvent::Final(" Scratch that. It's".into()),
            OrchestratorEvent::Unstable("in".into()),
            OrchestratorEvent::Final(" in plugins good.".into()),
            OrchestratorEvent::Unstable("The".into()),
            OrchestratorEvent::Final(" Then more.".into()),
            OrchestratorEvent::Transcribing,
        ],
        "It ships in plugins bad. Sorry. Scratch that.",
    );
}

fn retraction_across_the_hold(events: Vec<OrchestratorEvent>, first_piece: &str) {
    let injector = MockInjector::new();
    let inject_log = injector.log();
    let pieces = Arc::new(Mutex::new(Vec::new()));
    let mut controller = DesktopController::builder()
        .trigger(ReleaseLate(0, Duration::from_millis(100)))
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(events_session(
            events,
            SessionOutcome::Completed {
                transcript: String::new(),
            },
        ))
        .processor(Retracts(Arc::clone(&pieces)))
        .build();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(controller.run());
    assert_eq!(
        *pieces.lock().unwrap(),
        [
            (first_piece.to_owned(), String::new()),
            (
                "It's in plugins good. Then more.".to_owned(),
                "It's in plugins good. Then more.".to_owned()
            ),
        ]
    );
    assert_eq!(
        inject_log.lock().unwrap().commits,
        ["It's in plugins good. Then more."]
    );
}

#[test]
fn held_text_is_typed_after_a_failure_and_dropped_on_a_cancel() {
    let failed = || SessionOutcome::Failed {
        code: "x".into(),
        failure: Failure::new("x", "y"),
    };
    // Heard while the key was held: the settled sentences go as they settle.
    assert_eq!(
        held_dictation(failed(), true).0,
        ["ONE. TWO.", " THREE. FO"]
    );
    assert_eq!(
        held_dictation(SessionOutcome::Aborted, true).0,
        ["ONE. TWO."]
    );
    // Heard after the stop: one commit with everything left, or none.
    let stopped =
        |outcome| held_dictation_released(outcome, true, Endings::default(), Duration::ZERO).0;
    assert_eq!(stopped(failed()), ["ONE. TWO. THREE. FO"]);
    assert_eq!(stopped(SessionOutcome::Aborted), <[String; 0]>::default());
}

/// A dictation whose steps hold text, stopped by the release: what the
/// session says before the stop, then after it, then it closes.
fn stopped_held_dictation(
    before: Vec<OrchestratorEvent>,
    after: Vec<OrchestratorEvent>,
) -> Vec<String> {
    let injector = MockInjector::new();
    let inject_log = injector.log();
    let mut slot = Some((before, after));
    let session = move |tx: mpsc::Sender<OrchestratorEvent>| {
        let (before, after) = slot.take().expect("single-use");
        let stop = StopHandle::default();
        let stopped = stop.clone();
        let run: SessionRun = Box::pin(async move {
            for e in before {
                drop(tx.send(e).await);
            }
            while !stopped.is_stopped() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            for e in after {
                drop(tx.send(e).await);
            }
            Ok(SessionOutcome::Completed {
                transcript: String::new(),
            })
        });
        (run, stop)
    };
    let mut controller = DesktopController::builder()
        .trigger(ScriptedTrigger::new([
            TriggerEdge::Press,
            TriggerEdge::Release,
        ]))
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(session)
        .processor(Shout(true, Endings::default()))
        .build();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(controller.run());
    inject_log.lock().unwrap().commits.clone()
}

/// Mutter keeps only the last of the commits it gets within one dispatch
/// (mutter#5087): the stop must leave one commit for everything not yet
/// typed, however the session's last events fall.
#[test]
fn the_stop_commits_everything_left_in_one_piece() {
    let commits = stopped_held_dictation(
        vec![
            OrchestratorEvent::Final("One. Two. Three.".into()),
            OrchestratorEvent::Unstable("Fo".into()),
            OrchestratorEvent::Transcribing,
        ],
        vec![
            OrchestratorEvent::Final(" Four. Five. Six.".into()),
            OrchestratorEvent::Transcribing,
        ],
    );
    assert_eq!(commits, ["ONE. TWO. THREE. FOUR. FIVE. SIX."]);
}

#[test]
fn a_held_dictation_ends_once_with_what_it_never_typed() {
    use myna_settings::history::Outcome;
    let endings = Endings::default();
    let done = SessionOutcome::Completed {
        transcript: String::new(),
    };
    held_dictation_ending(done, true, Arc::clone(&endings));
    held_dictation_ending(SessionOutcome::Aborted, true, Arc::clone(&endings));
    held_dictation_ending(SessionOutcome::Aborted, false, Arc::clone(&endings));
    // Without a graph, what streamed is reported as it went.
    assert_eq!(
        *endings.lock().unwrap(),
        [
            (Outcome::Typed, String::new()),
            (Outcome::Cancelled, "Three. Fo".into()),
            (Outcome::Typed, "passed One. Two.".into()),
            (Outcome::Typed, "passed  Three. Fo".into()),
            (Outcome::Cancelled, String::new()),
        ]
    );
}

// ── Escape twice gives the dictation up ──────────────────────────────────────

/// A processor whose dictation was cancelled with Escape: `.0` says so
/// from the start, and what it was told of the end is kept.
struct Given(Arc<myna_desktop::activity::Cancel>, Endings);

#[async_trait::async_trait]
impl myna_desktop::process::pipeline::Processor for Given {
    fn holds(&self) -> bool {
        true
    }
    fn cancel(&self) -> Option<Arc<myna_desktop::activity::Cancel>> {
        Some(Arc::clone(&self.0))
    }
    async fn process(&mut self, text: String) -> String {
        text
    }
    async fn finished(&mut self, ending: myna_settings::history::Outcome, unprocessed: &str) {
        self.1.lock().unwrap().push((ending, unprocessed.into()));
    }
}

#[test]
fn a_cancel_types_nothing_records_a_cancel_and_says_so() {
    use myna_settings::history::Outcome;
    let cancel = Arc::new(myna_desktop::activity::Cancel::default());
    cancel.set();
    let endings = Endings::default();
    let injector = MockInjector::new();
    let inject_log = injector.log();
    let indicator = MockIndicator::new();
    let states = indicator.log();
    let events = vec![
        OrchestratorEvent::Final("One. Two.".into()),
        OrchestratorEvent::Final(" Three. Fo".into()),
    ];
    let done = SessionOutcome::Completed {
        transcript: String::new(),
    };
    let mut controller = DesktopController::builder()
        .trigger(ScriptedTrigger::new([
            TriggerEdge::Press,
            TriggerEdge::Release,
        ]))
        .injector(injector)
        .indicator(indicator)
        .session(events_session(events, done))
        .processor(Given(cancel, Arc::clone(&endings)))
        .build();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(controller.run());
    assert_eq!(inject_log.lock().unwrap().commits, <[String; 0]>::default());
    let endings = endings.lock().unwrap().clone();
    assert_eq!(endings.len(), 1, "{endings:?}");
    assert_eq!(endings[0].0, Outcome::Cancelled);
    assert!(
        endings[0].1.contains("One. Two."),
        "kept in the record: {endings:?}"
    );
    assert!(
        states
            .lock()
            .unwrap()
            .contains(&IndicatorState::recoverable("Dictation cancelled")),
        "{:?}",
        states.lock().unwrap()
    );
}

// ── A setup with no Type output ignores the field entirely ───────────────────

/// Saves elsewhere only: types nowhere, keeps what it was given.
struct SavesOnly(Endings);

#[async_trait::async_trait]
impl myna_desktop::process::pipeline::Processor for SavesOnly {
    async fn process(&mut self, text: String) -> String {
        text
    }
    fn types(&self) -> bool {
        false
    }
    fn passed(&mut self, text: &str) {
        let passed = myna_settings::history::Outcome::Typed;
        self.0.lock().unwrap().push((passed, text.into()));
    }
    async fn finished(&mut self, ending: myna_settings::history::Outcome, _unprocessed: &str) {
        self.0.lock().unwrap().push((ending, "end".into()));
    }
}

fn saves_only(injector: MockInjector) -> (Endings, DesktopController) {
    let endings = Endings::default();
    let controller = DesktopController::builder()
        .trigger(ScriptedTrigger::new([
            TriggerEdge::Press,
            TriggerEdge::Release,
        ]))
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(two_segment_focus_session(SessionOutcome::Completed {
            transcript: "first second".into(),
        }))
        .processor(SavesOnly(Arc::clone(&endings)))
        .build();
    (endings, controller)
}

#[tokio::test]
async fn focus_moving_does_not_end_a_dictation_that_only_saves() {
    use myna_settings::history::Outcome;
    let injector = MockInjector::new().with_focus_event(myna_desktop::FocusEvent::FocusOut);
    let inject_log = injector.log();
    let (endings, mut controller) = saves_only(injector);
    controller.run().await;
    assert_eq!(
        *endings.lock().unwrap(),
        [
            (Outcome::Typed, "first second".into()),
            (Outcome::Typed, "end".into()),
        ],
        "everything heard is kept, and the dictation is not a focus loss"
    );
    assert_eq!(inject_log.lock().unwrap().acquires, 0, "no field is held");
}

#[tokio::test]
async fn a_closed_field_does_not_cancel_a_dictation_that_only_saves() {
    use myna_settings::history::Outcome;
    let injector = MockInjector::new().with_focus_event(myna_desktop::FocusEvent::TargetGone);
    let (endings, mut controller) = saves_only(injector);
    controller.run().await;
    assert_eq!(
        endings.lock().unwrap().last(),
        Some(&(Outcome::Typed, "end".into()))
    );
    assert_eq!(controller.state(), DictationState::Idle);
}

#[tokio::test]
async fn a_dictation_that_only_saves_needs_no_focused_field() {
    let injector = MockInjector::new().with_acquire(AcquireOutcome::NoTarget);
    let (endings, mut controller) = saves_only(injector);
    controller.run().await;
    assert_eq!(endings.lock().unwrap().len(), 2, "it ran");
}

// ── Retiring (snapd#2175592): only from Idle ────────────────────────────────

/// A trigger that delivers the edges a test sends it, then waits for more.
struct SentTrigger(mpsc::UnboundedReceiver<TriggerEdge>);

#[async_trait::async_trait]
impl myna_orchestrator::Trigger for SentTrigger {
    async fn next_edge(&mut self) -> Option<TriggerEdge> {
        self.0.recv().await
    }
}

/// A controller told to retire through the returned sender, whose sessions
/// hold their text back until `finish` and then complete.
fn retiring(
    finish: Arc<Notify>,
) -> (
    DesktopController,
    mpsc::UnboundedSender<TriggerEdge>,
    tokio::sync::watch::Sender<bool>,
    Arc<Mutex<myna_desktop::inject::mock::InjectorLog>>,
) {
    let (edges, received) = mpsc::unbounded_channel();
    let (retire, told) = tokio::sync::watch::channel(false);
    let injector = MockInjector::new();
    let log = injector.log();
    let session = move |tx: mpsc::Sender<OrchestratorEvent>| -> (SessionRun, StopHandle) {
        let finish = Arc::clone(&finish);
        let run: SessionRun = Box::pin(async move {
            finish.notified().await;
            drop(tx.send(OrchestratorEvent::Final("late".into())).await);
            Ok(SessionOutcome::Completed {
                transcript: "late".into(),
            })
        });
        (run, StopHandle::default())
    };
    let controller = DesktopController::builder()
        .trigger(SentTrigger(received))
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(session)
        .retire_when(told)
        .build();
    (controller, edges, retire, log)
}

const A_MINUTE: Duration = Duration::from_secs(60);

#[tokio::test(start_paused = true)]
async fn a_dictation_under_way_is_typed_before_the_controller_retires() {
    let finish = Arc::new(Notify::new());
    let (mut controller, edges, retire, log) = retiring(Arc::clone(&finish));
    let run = tokio::spawn(async move { controller.run().await });
    edges.send(TriggerEdge::Press).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    retire.send(true).unwrap();
    tokio::time::sleep(A_MINUTE).await;
    assert!(!run.is_finished(), "recording");
    edges.send(TriggerEdge::Release).unwrap();
    tokio::time::sleep(A_MINUTE).await;
    assert!(!run.is_finished(), "finalizing");
    finish.notify_one();
    let end = tokio::time::timeout(A_MINUTE, run).await.expect("retired");
    assert_eq!(end.unwrap(), myna_desktop::RunEnd::Retired);
    assert_eq!(log.lock().unwrap().commits, ["late"]);
}

#[tokio::test(start_paused = true)]
async fn retiring_waits_out_the_idle_time_and_can_be_taken_back() {
    use myna_desktop::controller::RETIRE_AFTER_IDLE;
    let (mut controller, _edges, retire, _log) = retiring(Arc::default());
    let run = tokio::spawn(async move { controller.run().await });
    retire.send(true).unwrap();
    tokio::time::sleep(
        RETIRE_AFTER_IDLE
            .checked_sub(Duration::from_secs(1))
            .unwrap(),
    )
    .await;
    assert!(!run.is_finished(), "the last notice is still up");
    retire.send(false).unwrap();
    tokio::time::sleep(A_MINUTE).await;
    assert!(!run.is_finished(), "taken back");
    retire.send(true).unwrap();
    tokio::time::timeout(A_MINUTE, run)
        .await
        .expect("retired")
        .unwrap();
}

/// A watcher that gave up says nothing: its last word stands.
#[tokio::test(start_paused = true)]
async fn a_gone_retire_sender_never_ends_the_controller() {
    let (mut controller, _edges, retire, _log) = retiring(Arc::default());
    drop(retire);
    let run = tokio::spawn(async move { controller.run().await });
    tokio::time::sleep(A_MINUTE).await;
    assert!(!run.is_finished());
}

// ── Exiting mid-dictation ───────────────────────────────────────────────────

/// A daemon stopped while listening used to leave its toast open: the run
/// was dropped before the indicator heard anything.
#[tokio::test(start_paused = true)]
async fn a_daemon_stopped_mid_dictation_hides_its_indicator() {
    let (edges, received) = mpsc::unbounded_channel();
    let indicator = MockIndicator::new();
    let log = indicator.log();
    let session = |_: mpsc::Sender<OrchestratorEvent>| -> (SessionRun, StopHandle) {
        (Box::pin(std::future::pending()), StopHandle::default())
    };
    let mut controller = DesktopController::builder()
        .trigger(SentTrigger(received))
        .injector(MockInjector::new())
        .indicator(indicator)
        .session(session)
        .build();
    edges.send(TriggerEdge::Press).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), controller.run())
            .await
            .is_err(),
        "still listening"
    );
    assert_eq!(log.lock().unwrap().last(), Some(&IndicatorState::Recording));
    controller.shut_down().await;
    assert_eq!(log.lock().unwrap().last(), Some(&IndicatorState::Hidden));
}

// ── What a dictation reports of how it ended ─────────────────────────────────

/// How each dictation ended, as the record says, when the field is lost.
fn ending_after(event: myna_desktop::FocusEvent) -> myna_settings::history::Outcome {
    let endings = Endings::default();
    let mut controller = DesktopController::builder()
        .trigger(ScriptedTrigger::new([TriggerEdge::Press]))
        .injector(MockInjector::new().with_focus_event(event))
        .indicator(MockIndicator::new())
        .session(two_segment_focus_session(SessionOutcome::Completed {
            transcript: "first second".into(),
        }))
        .processor(Shout(false, Arc::clone(&endings)))
        .build();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(controller.run());
    let endings = endings.lock().unwrap();
    endings.last().expect("the dictation ended").0
}

#[test]
fn a_dictation_that_lost_its_field_is_recorded_as_a_focus_loss() {
    use myna_desktop::FocusEvent;
    use myna_settings::history::Outcome;
    assert_eq!(ending_after(FocusEvent::FocusOut), Outcome::FocusLost);
    assert_eq!(ending_after(FocusEvent::TargetGone), Outcome::FocusLost);
}

#[tokio::test]
async fn a_backend_that_failed_is_an_error_not_a_notice() {
    use myna_orchestrator::BackendError;
    use myna_orchestrator::backend::share::{ResolveError, Unusable};

    let indicator = MockIndicator::new();
    let indicate_log = indicator.log();
    let last_errors = indicator.last_errors();
    let session = |_events: mpsc::Sender<OrchestratorEvent>| -> (SessionRun, StopHandle) {
        let run: SessionRun = Box::pin(async {
            Err(BackendError::Resolve(ResolveError::NotConnected(
                Unusable::default(),
            )))
        });
        (run, StopHandle::default())
    };
    let mut controller = build(
        [TriggerEdge::Press, TriggerEdge::Release],
        MockInjector::new(),
        indicator,
        session,
    );
    controller.run().await;

    assert!(matches!(
        indicate_log.lock().unwrap().last(),
        Some(IndicatorState::Error { .. })
    ));
    assert_eq!(last_errors.lock().unwrap().len(), 1, "it failed");
    assert_eq!(controller.state(), DictationState::Idle);
}

#[tokio::test]
async fn a_dictation_that_captured_nothing_publishes_no_input_levels() {
    let indicator = MockIndicator::new();
    let levels = indicator.input_levels();
    let session = events_session(
        vec![OrchestratorEvent::Ready],
        SessionOutcome::Completed {
            transcript: String::new(),
        },
    );
    let mut controller = build(
        [TriggerEdge::Press, TriggerEdge::Release],
        MockInjector::new(),
        indicator,
        session,
    );
    controller.run().await;
    assert!(levels.lock().unwrap().is_empty(), "{:?}", levels.lock());
}

#[tokio::test]
async fn each_lost_chunk_of_audio_is_counted_up_and_shown() {
    let indicator = MockIndicator::new();
    let drops = indicator.audio_drops();
    let session = events_session(
        vec![
            OrchestratorEvent::Ready,
            OrchestratorEvent::AudioDropped,
            OrchestratorEvent::AudioDropped,
            OrchestratorEvent::AudioDropped,
        ],
        SessionOutcome::Completed {
            transcript: String::new(),
        },
    );
    let mut controller = build(
        [TriggerEdge::Press, TriggerEdge::Release],
        MockInjector::new(),
        indicator,
        session,
    );
    controller.run().await;
    assert_eq!(*drops.lock().unwrap(), [1, 2, 3]);
}

/// Text held for its steps while the key is down, then the session fails:
/// a failure is the last word, so everything heard goes out with it.
#[test]
fn a_failure_while_text_is_held_types_all_of_it_at_once() {
    let injector = MockInjector::new();
    let inject_log = injector.log();
    let events = vec![
        OrchestratorEvent::Final("One. Two.".into()),
        OrchestratorEvent::Final(" Three. Fo".into()),
        OrchestratorEvent::Error {
            code: "x".into(),
            failure: Failure::new("x", "y"),
        },
    ];
    let failed = SessionOutcome::Failed {
        code: "x".into(),
        failure: Failure::new("x", "y"),
    };
    let mut controller = DesktopController::builder()
        .trigger(ReleaseLate(0, Duration::from_millis(100)))
        .injector(injector)
        .indicator(MockIndicator::new())
        .session(events_session(events, failed))
        .processor(Shout(true, Endings::default()))
        .build();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(controller.run());
    assert_eq!(inject_log.lock().unwrap().commits, ["ONE. TWO. THREE. FO"]);
}
