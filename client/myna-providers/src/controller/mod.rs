//! Desktop dictation controller — the persistent push-to-talk loop (T009–T011).
//!
//! Coordinates four async boundaries:
//! - [`Trigger`] (hotkey `Press`/`Release` edges),
//! - [`Injector`] (focus-bound text insertion + focus-loss stream),
//! - [`Indicator`] (visible dictation state),
//! - [`SessionFactory`] (spawns one `myna-orchestrator` session per utterance).
//!
//! All four are traits with mock implementations, so the entire state machine —
//! commit-only insertion, focus-loss suppression, secure-field refusal,
//! pre-capture error abort, rapid re-press — is tested deterministically without
//! a display server, microphone, or inference backend.

mod routing;
mod sleep;
mod state;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{BoxStream, StreamExt};
use gettextrs::gettext;
use tokio::sync::{mpsc, watch};

use myna_audio::AudioStats;
use myna_orchestrator::{BackendError, OrchestratorEvent, SessionOutcome, StopHandle};
use myna_settings::history;

use crate::hold::{DraftView, NoDraftView};
use crate::indicator::{Indicator, IndicatorState, InputLevels};
use crate::live::Live;
use crate::pipeline::{Processor, Unprocessed};
use myna_orchestrator::{Trigger, TriggerEdge};
use myna_platform_linux::inject::{FocusEvent, InjectError, Injector, Target};
use sleep::{Skew, SleepWatch};

pub use state::{
    AudioDrops, AutoStop, ChannelSink, Delivery, DictationState, InputQuality, MIN_SNR_DB,
    RETIRE_AFTER_IDLE, RunEnd, Session, SessionFactory, SessionRun, auto_stop_due,
    completion_indicator_state, event_to_indicator, input_quality,
};

use routing::{
    DriveState, Held, RouteFlags, Tail, Utterance, enter_finalizing, finish_release,
    handle_auto_stop, handle_focus_event, handle_sleep, handle_trigger_edge, release_tail,
    report_failure, retirement, route_event, wait_cancel,
};
use state::{
    Detached, Ending, Headline, advance, closed_tap, dictates_into, ensure_finalizing,
    finalize_state, quality_of,
};

/// Outcome of driving one utterance's event loop to completion.
struct DrivenUtterance {
    outcome: Result<SessionOutcome, BackendError>,
    ending: Ending,
    utterance: Utterance,
    tail: String,
    lost: String,
    holds: bool,
}

// ── Controller ─────────────────────────────────────────────────────────────────

/// The desktop session controller. Build with [`DesktopController::builder`].
pub struct DesktopController {
    trigger: Box<dyn Trigger>,
    injector: Box<dyn Injector>,
    indicator: Box<dyn Indicator>,
    session: Box<dyn SessionFactory>,
    state: DictationState,
    preedit: Live<bool>,
    auto_stop: Live<AutoStop>,
    skew: Skew,
    stop_tail: Duration,
    stop_quiet: Duration,
    /// Backend warnings already shown once this daemon run (deduped by
    /// `code`, falling back to `headline`).
    warned: BTreeSet<String>,
    /// What happens to transcribed text before (or instead of) typing it.
    processor: Box<dyn Processor>,
    /// Where text held back for processing is shown while the user speaks.
    draft: Box<dyn DraftView>,
    /// When one of these holds `true` for [`RETIRE_AFTER_IDLE`] while idle,
    /// [`DesktopController::run`] returns [`RunEnd::Retired`].
    retire: Vec<watch::Receiver<bool>>,
}

impl std::fmt::Debug for DesktopController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopController")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Builder for [`DesktopController`]. Requires a trigger, injector, indicator,
/// and session factory (mocks in tests, the control socket and a text input
/// backend in the binary).
///
/// The four required boundaries are tracked in the type parameters so
/// [`DesktopControllerBuilder::build`] is only callable once all four have been
/// supplied, turning a missing boundary into a compile error rather than a
/// runtime panic.
pub struct DesktopControllerBuilder<T = (), I = (), N = (), S = ()> {
    trigger: T,
    injector: I,
    indicator: N,
    session: S,
    preedit: Live<bool>,
    auto_stop: Live<AutoStop>,
    skew: Skew,
    stop_tail: Duration,
    stop_quiet: Duration,
    processor: Option<Box<dyn Processor>>,
    draft: Option<Box<dyn DraftView>>,
    retire: Vec<watch::Receiver<bool>>,
}

impl Default for DesktopControllerBuilder {
    fn default() -> Self {
        Self {
            trigger: (),
            injector: (),
            indicator: (),
            session: (),
            preedit: Live::default(),
            auto_stop: Live::default(),
            skew: sleep::system_skew(),
            stop_tail: Duration::ZERO,
            stop_quiet: Duration::ZERO,
            processor: None,
            draft: None,
            retire: Vec::new(),
        }
    }
}

impl<T, I, N, S> std::fmt::Debug for DesktopControllerBuilder<T, I, N, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopControllerBuilder")
            .finish_non_exhaustive()
    }
}

impl<T, I, N, S> DesktopControllerBuilder<T, I, N, S> {
    #[must_use]
    pub fn trigger(
        self,
        trigger: impl Trigger + 'static,
    ) -> DesktopControllerBuilder<Box<dyn Trigger>, I, N, S> {
        DesktopControllerBuilder {
            trigger: Box::new(trigger),
            injector: self.injector,
            indicator: self.indicator,
            session: self.session,
            preedit: self.preedit,
            auto_stop: self.auto_stop,
            skew: self.skew,
            stop_tail: self.stop_tail,
            stop_quiet: self.stop_quiet,
            processor: self.processor,
            draft: self.draft,
            retire: self.retire,
        }
    }

    #[must_use]
    pub fn injector(
        self,
        injector: impl Injector + 'static,
    ) -> DesktopControllerBuilder<T, Box<dyn Injector>, N, S> {
        DesktopControllerBuilder {
            trigger: self.trigger,
            injector: Box::new(injector),
            indicator: self.indicator,
            session: self.session,
            preedit: self.preedit,
            auto_stop: self.auto_stop,
            skew: self.skew,
            stop_tail: self.stop_tail,
            stop_quiet: self.stop_quiet,
            processor: self.processor,
            draft: self.draft,
            retire: self.retire,
        }
    }

    #[must_use]
    pub fn indicator(
        self,
        indicator: impl Indicator + 'static,
    ) -> DesktopControllerBuilder<T, I, Box<dyn Indicator>, S> {
        DesktopControllerBuilder {
            trigger: self.trigger,
            injector: self.injector,
            indicator: Box::new(indicator),
            session: self.session,
            preedit: self.preedit,
            auto_stop: self.auto_stop,
            skew: self.skew,
            stop_tail: self.stop_tail,
            stop_quiet: self.stop_quiet,
            processor: self.processor,
            draft: self.draft,
            retire: self.retire,
        }
    }

    #[must_use]
    pub fn session(
        self,
        session: impl SessionFactory + 'static,
    ) -> DesktopControllerBuilder<T, I, N, Box<dyn SessionFactory>> {
        DesktopControllerBuilder {
            trigger: self.trigger,
            injector: self.injector,
            indicator: self.indicator,
            session: Box::new(session),
            preedit: self.preedit,
            auto_stop: self.auto_stop,
            skew: self.skew,
            stop_tail: self.stop_tail,
            stop_quiet: self.stop_quiet,
            processor: self.processor,
            draft: self.draft,
            retire: self.retire,
        }
    }

    /// Enable streaming preedit (R9): `Unstable` hypotheses are rendered in
    /// the target's preedit region (volatile, replaced per update, cleared by
    /// the next commit) when the injector's capabilities include preedit. Off
    /// by default — the commit-only guarantee (FR-012) holds unless explicitly
    /// relaxed.
    ///
    /// Takes a plain `bool` where the answer is fixed (every test), or a
    /// [`Live<bool>`] where it can change under a running daemon.
    #[must_use]
    pub fn preedit(mut self, on: impl Into<Live<bool>>) -> Self {
        self.preedit = on.into();
        self
    }

    /// End sessions by policy (the silence timeout). Off by default,
    /// which is hold-to-talk's contract and what every existing test expects.
    #[must_use]
    pub fn auto_stop(mut self, policy: impl Into<Live<AutoStop>>) -> Self {
        self.auto_stop = policy.into();
        self
    }

    /// How the machine's sleep is told: a clock that runs on while it
    /// sleeps, minus one that stops (see [`sleep`]). The system's by default.
    #[must_use]
    pub fn skew(mut self, skew: impl Fn() -> Duration + Send + Sync + 'static) -> Self {
        self.skew = Arc::new(skew);
        self
    }

    /// How long capture goes on after the stop press, before the session is
    /// told to stop and the stop cue can sound: a word still being said as
    /// the key came up is finished in the audio. None by default.
    #[must_use]
    pub fn stop_tail(mut self, tail: Duration) -> Self {
        self.stop_tail = tail;
        self
    }

    /// With a tail, how long the input must already have been quiet at the
    /// stop press for capture to stop at once, and how long it must be
    /// quiet before the tail is cut short: the tail is a cap, not a wait.
    /// Zero (the default) keeps the whole tail, and so does an utterance
    /// with no level tap.
    #[must_use]
    pub fn stop_quiet(mut self, quiet: Duration) -> Self {
        self.stop_quiet = quiet;
        self
    }

    /// Process text on its way to the field. By default it is typed as heard.
    #[must_use]
    pub fn processor(mut self, processor: impl Processor + 'static) -> Self {
        self.processor = Some(Box::new(processor));
        self
    }

    /// End [`DesktopController::run`] once `retire`, or another given here,
    /// has held true while idle. Never by default.
    #[must_use]
    pub fn retire_when(mut self, retire: watch::Receiver<bool>) -> Self {
        self.retire.push(retire);
        self
    }

    /// Where text held back for processing is shown. Nowhere by default.
    #[must_use]
    pub fn draft(mut self, view: impl DraftView + 'static) -> Self {
        self.draft = Some(Box::new(view));
        self
    }
}

impl
    DesktopControllerBuilder<
        Box<dyn Trigger>,
        Box<dyn Injector>,
        Box<dyn Indicator>,
        Box<dyn SessionFactory>,
    >
{
    /// Finish the controller once all four required boundaries are supplied.
    pub fn build(self) -> DesktopController {
        DesktopController {
            trigger: self.trigger,
            injector: self.injector,
            indicator: self.indicator,
            session: self.session,
            state: DictationState::Idle,
            preedit: self.preedit,
            auto_stop: self.auto_stop,
            skew: self.skew,
            stop_tail: self.stop_tail,
            stop_quiet: self.stop_quiet,
            warned: BTreeSet::new(),
            processor: self.processor.unwrap_or_else(|| Box::new(Unprocessed)),
            draft: self.draft.unwrap_or_else(|| Box::new(NoDraftView)),
            retire: self.retire,
        }
    }
}

impl DesktopController {
    pub fn builder() -> DesktopControllerBuilder {
        DesktopControllerBuilder::default()
    }

    /// The current dictation state (for tests / diagnostics).
    pub fn state(&self) -> DictationState {
        self.state
    }

    /// The persistent push-to-talk loop: await a `Press`, run one utterance,
    /// return to Idle, repeat. Ends only at Idle: when the trigger is
    /// exhausted (`None` — stdin EOF / shortcut unbound), or when told to
    /// retire (see [`DesktopControllerBuilder::retire_when`]).
    pub async fn run(&mut self) -> RunEnd {
        loop {
            // Idle: wait for a Press. Stray Releases are ignored.
            loop {
                // Biased: a press already waiting is dictated first.
                let edge = tokio::select! {
                    biased;
                    edge = self.trigger.next_edge() => edge,
                    () = retirement(&mut self.retire) => return RunEnd::Retired,
                };
                match edge {
                    Some(TriggerEdge::Press) => break,
                    Some(TriggerEdge::Release) => {}
                    None => return RunEnd::TriggerClosed,
                }
            }
            self.run_one_utterance().await;
        }
    }

    /// Hide what the indicator shows: for a daemon that is exiting while an
    /// utterance may be under way, whose `run` was dropped half way.
    pub async fn shut_down(&mut self) {
        self.indicator.set_state(IndicatorState::Hidden).await;
    }

    /// Run exactly one Press→(Release|terminal|focus-loss) utterance.
    async fn run_one_utterance(&mut self) {
        advance(&mut self.state, DictationState::Starting);
        myna_core::info_log!("ctrl", "press: starting utterance");

        let Some((mut target, supports_preedit)) = self.acquire_target().await else {
            return;
        };

        // Own the focus stream so we can select on it while still driving the
        // target (`commit`/`release`) - the stream is `'static`.
        let focus: BoxStream<'static, FocusEvent> = target.focus_events();

        // Start the session (capture begins at press, inside the factory).
        let (events_tx, events_rx) = mpsc::channel::<OrchestratorEvent>(64);
        let Session { run, stop, stats } = self.session.start(events_tx);
        // Policed only while capture is live; a session that never opened the
        // microphone has nothing to police and must not even wake the loop.
        let (mut stats, stats_open) = match stats {
            Some(stats) => (stats, true),
            None => (closed_tap(), false),
        };

        advance(&mut self.state, DictationState::Recording);
        self.indicator.set_state(IndicatorState::Recording).await;

        let driven = self
            .drive_utterance(
                target.as_mut(),
                focus,
                run,
                stop,
                &mut stats,
                stats_open,
                events_rx,
                supports_preedit,
            )
            .await;

        let (ending, utterance, saved) = self.finish_utterance(target, driven, &stats).await;

        self.publish_disposition(ending, utterance, saved, &stats)
            .await;
    }

    /// Prepare the processor and acquire the focused text target (or a
    /// [`Detached`] target when the active graph does not type). Returns
    /// `None` after aborting before capture on refusal/error.
    async fn acquire_target(&mut self) -> Option<(Box<dyn Target>, bool)> {
        // Read before the field: a setup that does not type needs none, so
        // no focused field, secure field or focus move can touch it.
        self.processor.prepare();
        let types = self.processor.types();
        let capabilities = self.injector.capabilities();
        if types && !dictates_into(capabilities.secure_field_detection) {
            self.abort_before_capture(InjectError::SecureField).await;
            return None;
        }
        // Acquire the target focused *now*. Secure/no-target/unavailable →
        // surface an error and abort without ever capturing audio (FR-021/023).
        let target: Box<dyn Target> = if types {
            match self.injector.acquire().await {
                Ok(target) => target,
                Err(err) => {
                    self.abort_before_capture(err).await;
                    return None;
                }
            }
        } else {
            Box::new(Detached)
        };
        Some((target, capabilities.preedit))
    }

    /// Drive the biased `select!` loop for one utterance until the session has
    /// produced its result and its event queue is closed and drained.
    #[expect(
        clippy::too_many_arguments,
        reason = "disjoint utterance streams and handles borrowed into the select loop"
    )]
    #[expect(
        clippy::similar_names,
        reason = "stats (AudioStats) and state (DictationState) are distinct domain terms"
    )]
    async fn drive_utterance(
        &mut self,
        target: &mut dyn Target,
        mut focus: BoxStream<'static, FocusEvent>,
        run: SessionRun,
        stop: StopHandle,
        stats: &mut watch::Receiver<AudioStats>,
        mut stats_open: bool,
        mut events_rx: mpsc::Receiver<OrchestratorEvent>,
        supports_preedit: bool,
    ) -> DrivenUtterance {
        let tapped = stats_open;
        let tail = Tail {
            cap: self.stop_tail,
            quiet: self.stop_quiet,
        };
        let cancel = self.processor.cancel();
        let indicator = &mut self.indicator;
        let trigger = &mut self.trigger;
        let state = &mut self.state;
        let preedit = self.preedit.clone();
        let auto_stop = self.auto_stop.clone();
        let mut asleep = SleepWatch::new(Arc::clone(&self.skew));
        let warned = &self.warned;
        let mut held = Held {
            on: self.processor.holds(),
            processor: self.processor.as_mut(),
            draft: self.draft.as_mut(),
            tail: String::new(),
            lost: String::new(),
        };

        tokio::pin!(run);
        let mut drive = DriveState::new();
        let mut cancelled = false;
        let mut events_open = true;
        let mut done: Option<Result<SessionOutcome, BackendError>> = None;

        let outcome = loop {
            if !events_open {
                if let Some(result) = done.take() {
                    break result;
                }
            }
            tokio::select! {
                biased;
                // Biasing `focus` → `trigger` before hot `events_rx` preserves
                // focus-loss precedence without starving press→release latency.
                fe = focus.next(), if drive.focus_open => {
                    handle_focus_event(fe, &stop, state, indicator.as_mut(), trigger.as_mut(), &mut drive).await;
                }
                () = wait_cancel(cancel.as_deref()), if !cancelled => {
                    myna_core::info_log!("ctrl", "cancelled with Escape");
                    cancelled = true;
                    stop.stop();
                    drive.ending = drive.ending.or(Ending::Cancelled);
                    enter_finalizing(state, indicator.as_mut()).await;
                    trigger.resync().await;
                    drive.trigger_open = false;
                }
                () = async { myna_clock::sleep_until(drive.release_at.unwrap_or_else(tokio::time::Instant::now)).await },
                    if drive.release_at.is_some() && done.is_none() =>
                {
                    drive.release_at = None;
                    finish_release(&stop, state, indicator.as_mut()).await;
                }
                edge = trigger.next_edge(), if drive.trigger_open && done.is_none() => {
                    handle_trigger_edge(edge, target, &stop, state, indicator.as_mut(), &mut drive, release_tail(tail, stats_open.then(|| *stats.borrow()).as_ref())).await;
                }
                changed = stats.changed(), if stats_open && done.is_none() => {
                    if changed.is_err() {
                        stats_open = false;
                    } else if auto_stop_due(&stats.borrow(), auto_stop.get()) {
                        handle_auto_stop(&stop, state, indicator.as_mut(), trigger.as_mut(), &mut drive.trigger_open, &mut stats_open).await;
                    } else if drive.release_at.is_some() && tail.quiet_enough(&stats.borrow()) {
                        drive.release_at = None;
                        finish_release(&stop, state, indicator.as_mut()).await;
                    }
                }
                () = asleep.slept(), if drive.trigger_open && done.is_none() => {
                    handle_sleep(&stop, state, indicator.as_mut(), trigger.as_mut(), &mut drive.trigger_open, &mut stats_open).await;
                }
                result = &mut run, if done.is_none() => done = Some(result),
                ev = events_rx.recv(), if events_open => match ev {
                    Some(ev) => {
                        let flags = RouteFlags {
                            ending: drive.ending,
                            preedit: preedit.get() && supports_preedit && held.processor.types(),
                            unvoiced: tapped && stats.borrow().last_speech.is_none(),
                            warned,
                        };
                        drive.ending = route_event(ev, target, indicator.as_mut(), state, flags, &mut drive.utterance, &mut held).await;
                    }
                    None => events_open = false,
                },
            }
        };

        if cancel.as_ref().is_some_and(|c| c.is_set()) {
            drive.ending = drive.ending.or(Ending::Cancelled);
        }

        DrivenUtterance {
            outcome,
            ending: drive.ending,
            utterance: drive.utterance,
            tail: held.tail,
            lost: held.lost,
            holds: held.on,
        }
    }

    /// Flush remaining buffered text, clear the draft view, record history,
    /// release the target, and publish input levels and backend warnings.
    async fn finish_utterance(
        &mut self,
        mut target: Box<dyn Target>,
        driven: DrivenUtterance,
        stats: &watch::Receiver<AudioStats>,
    ) -> (
        (Result<SessionOutcome, BackendError>, Ending),
        Utterance,
        Option<String>,
    ) {
        let _zone = myna_core::zone::enter("ctrl.finish_utterance");
        let DrivenUtterance {
            outcome,
            mut ending,
            mut utterance,
            tail,
            lost,
            holds,
        } = driven;
        let mut held = Held {
            on: holds,
            processor: self.processor.as_mut(),
            draft: self.draft.as_mut(),
            tail,
            lost,
        };

        // Safety flush: normally the terminal `done` already flushed the
        // buffered burst in `route_event` (leaving the buffer empty); this
        // catches a completed run whose last event was a `Final` with nothing
        // after it. Held text has not been typed at all, so it is typed even
        // when the session failed after hearing it; only a cancel drops it.
        let finish = match outcome {
            Ok(SessionOutcome::Completed { .. }) => true,
            Ok(SessionOutcome::Aborted) => false,
            _ => held.on,
        };
        if finish {
            let all = utterance.buffer.pending.len();
            ending = ending.or(utterance
                .buffer
                .flush(target.as_mut(), ending.writes_allowed(), all, &mut held)
                .await);
        }
        if held.on {
            held.draft.show("", "").await;
        }
        let mut unprocessed = std::mem::take(&mut held.lost);
        let recorded = match (&outcome, ending) {
            (Ok(SessionOutcome::Aborted), _) | (_, Ending::Cancelled) => {
                crate::hold::append(&mut unprocessed, &utterance.buffer.pending);
                history::Outcome::Cancelled
            }
            (_, Ending::FocusLost | Ending::TargetGone) => history::Outcome::FocusLost,
            _ => history::Outcome::Typed,
        };
        held.processor.finished(recorded, &unprocessed).await;
        let saved = held.processor.notice();
        // Release settles any commit held for an unresolved blip before
        // publishing the completion disposition.
        if let Err(err) = target.release().await {
            ending = ending.or(utterance.buffer.record(Err(err)));
        }
        let heard = *stats.borrow();
        if heard.captured > Duration::ZERO {
            self.indicator
                .set_input_levels(InputLevels {
                    offset: heard.offset,
                    noise_floor: heard.noise_floor,
                    speech_level: heard.speech_level,
                    snr_db: heard.snr_db,
                })
                .await;
        }
        if let Some(warning) = &utterance.serving {
            self.indicator
                .set_backend_warning(warning.as_deref().unwrap_or_default())
                .await;
        }
        ((outcome, ending), utterance, saved)
    }

    /// Publish the terminal indicator state, resync trigger parity on
    /// non-Release endings, return to `Idle`, and discard queued pokes.
    async fn publish_disposition(
        &mut self,
        (outcome, ending): (Result<SessionOutcome, BackendError>, Ending),
        utterance: Utterance,
        saved: Option<String>,
        stats: &watch::Receiver<AudioStats>,
    ) {
        if ending == Ending::TargetGone {
            myna_core::info_log!("ctrl", "utterance cancelled: dictation target closed");
            report_failure(
                self.indicator.as_mut(),
                gettext("Text field closed"),
                "dictation target closed",
            )
            .await;
            finalize_state(&mut self.state, DictationState::Cancelled);
        } else if ending == Ending::Cancelled {
            myna_core::info_log!("ctrl", "utterance cancelled with Escape");
            self.indicator
                .set_state(IndicatorState::recoverable(gettext("Dictation cancelled")))
                .await;
            finalize_state(&mut self.state, DictationState::Cancelled);
            self.trigger.resync().await;
        } else {
            self.publish_outcome(outcome, ending, &utterance, saved, stats)
                .await;
        }

        advance(&mut self.state, DictationState::Idle);
        // Drain any hotkey pokes that queued while we were in Finalizing (with
        // the trigger paused): otherwise the outer `run()` loop would deliver
        // them one-by-one on next_edge(), each flipping the toggle and driving
        // a ghost Recording→Finalizing cycle per spam poke. No-op for
        // the stdin trigger, where every edge is real.
        self.trigger.discard_pending().await;
    }

    async fn publish_outcome(
        &mut self,
        outcome: Result<SessionOutcome, BackendError>,
        ending: Ending,
        utterance: &Utterance,
        saved: Option<String>,
        stats: &watch::Receiver<AudioStats>,
    ) {
        match outcome {
            Ok(SessionOutcome::Completed { transcript }) => {
                myna_core::info_log!("ctrl", "utterance completed");
                myna_core::zone::mark("ctrl.completed");
                ensure_finalizing(&mut self.state);
                let warning = utterance.warning.as_ref();
                let completion = completion_indicator_state(
                    &transcript,
                    ending.delivery(utterance.buffer.dropped()),
                    quality_of(stats),
                    warning.map(|w| w.headline.as_str()),
                    warning.is_some_and(|w| w.explains_silence),
                );
                if let Some(warning) = warning {
                    if completion == IndicatorState::recoverable(warning.headline.as_str()) {
                        self.warned.insert(warning.key.clone());
                    }
                }
                let completion = match saved {
                    Some(notice) => IndicatorState::recoverable(notice),
                    None => completion,
                };
                self.indicator.set_state(completion).await;
                finalize_state(&mut self.state, DictationState::Completed);
            }
            Ok(SessionOutcome::Aborted) => {
                myna_core::info_log!("ctrl", "utterance aborted");
                finalize_state(&mut self.state, DictationState::Cancelled);
                // The Press that opened this utterance may never have been
                // answered by a Release read off the trigger (the abort is
                // not itself a release edge e.g. target-gone); resync so
                // the next toggle is a fresh Press, not a stray Release.
                self.trigger.resync().await;
            }
            Ok(SessionOutcome::Failed { failure, .. }) => {
                myna_core::info_log!(
                    "ctrl",
                    "utterance FAILED: {} ({})",
                    failure.headline,
                    failure.detail
                );
                report_failure(self.indicator.as_mut(), failure.headline, &failure.detail).await;
                finalize_state(&mut self.state, DictationState::Error);
                // A hard failure is not a Release edge: the toggle's Press
                // was consumed with no matching Release, so resync or the
                // next toggle reads as a swallowed Release (need two
                // toggles to restart). Same as the FocusOut/TargetGone
                // resync below (manual test report, 2026-07-31).
                self.trigger.resync().await;
            }
            Err(err) if err.needs_restart() => {
                // A model connected after login: the daemon restarts to
                // see it. Nothing failed, so this is a notice.
                myna_core::info_log!("ctrl", "utterance needs a restart: {err}");
                self.indicator
                    .set_state(IndicatorState::recoverable(err.headline()))
                    .await;
                finalize_state(&mut self.state, DictationState::Cancelled);
                self.trigger.resync().await;
            }
            Err(err) => {
                myna_core::info_log!("ctrl", "utterance backend ERROR: {err}");
                report_failure(self.indicator.as_mut(), err.headline(), &err.to_string()).await;
                finalize_state(&mut self.state, DictationState::Error);
                // Same toggle-parity fix as the Failed branch above.
                self.trigger.resync().await;
            }
        }
    }

    /// A pre-capture failure (secure field / no target / unreachable backend):
    /// show an error, never capture. `acquire` already rolled back.
    async fn abort_before_capture(&mut self, err: InjectError) {
        // A focus loss here reads as one once capture is running: the field we
        // were handed stopped being ours before it began.
        let message = err.headline();
        myna_core::info_log!(
            "ctrl",
            "acquire failed, aborting before capture: {message} ({err})"
        );
        report_failure(self.indicator.as_mut(), message, &err.to_string()).await;
        advance(&mut self.state, DictationState::Error);
        // A pre-capture abort is not a Release edge — the toggle's Press was
        // consumed and never matched, so resync or the next toggle reads as a
        // swallowed Release and the user needs two toggles to restart.
        self.trigger.resync().await;
        advance(&mut self.state, DictationState::Idle);
    }
}
