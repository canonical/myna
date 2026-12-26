//! Event routing, commit coalescing, and helper transitions for
//! [`super::DesktopController`].

use std::collections::BTreeSet;

use tokio::sync::watch;

use myna_orchestrator::OrchestratorEvent;

use crate::activity::Cancel;
use crate::hold::DraftView;
use crate::indicator::{Indicator, IndicatorState};
use crate::pipeline::Processor;
use myna_orchestrator::{Trigger, TriggerEdge};
use myna_platform_linux::inject::{FocusEvent, InjectError, Target};

use myna_orchestrator::StopHandle;

use super::state::{
    AudioDrops, DictationState, Ending, RETIRE_AFTER_IDLE, advance, event_to_indicator,
};

/// Return once one of `retire` has held true for [`RETIRE_AFTER_IDLE`] from
/// now.
pub(super) async fn retirement(retire: &mut [watch::Receiver<bool>]) {
    if retire.is_empty() {
        return std::future::pending().await;
    }
    let held = retire.iter_mut().map(|retire| Box::pin(held(retire)));
    futures_util::future::select_all(held).await;
}

async fn held(retire: &mut watch::Receiver<bool>) {
    while retire.wait_for(|retire| *retire).await.is_ok() {
        tokio::select! {
            () = myna_orchestrator::clock::sleep(RETIRE_AFTER_IDLE) => return,
            changed = retire.changed() => if changed.is_err() {
                break;
            },
        }
    }
    std::future::pending::<()>().await;
}

/// Surface a user-visible failure on stderr AND the indicator. The stderr copy
/// matters because the indicator can be invisible: in `--dbus` mode it only
/// updates `com.canonical.Myna.Dictation` properties, which nothing renders unless the
/// myna-shell extension is installed - a failed press then looks like "nothing
/// happened" (the 2026-08-18 silent-death debug session). stderr always
/// reaches the terminal/journal the daemon was started from. Recoverable
/// notices ("No speech detected") are NOT printed - they are normal outcomes.
///
/// The indicator shows `headline`; `detail`, the untranslated cause, goes to
/// stderr with it and is kept as the last error for Settings Diagnostics.
pub(super) async fn report_failure(
    indicator: &mut dyn Indicator,
    headline: impl Into<String>,
    detail: &str,
) {
    let headline = headline.into();
    myna_core::info_log!("controller", "{headline} ({detail})");
    indicator.set_last_error(&headline, detail).await;
    indicator
        .set_state(IndicatorState::critical(headline))
        .await;
}

/// Enter `Finalizing` from an active state (idempotent — a no-op if already
/// finalizing or past it).
pub(super) async fn enter_finalizing(state: &mut DictationState, indicator: &mut dyn Indicator) {
    if matches!(
        *state,
        DictationState::Recording | DictationState::Transcribing
    ) {
        advance(state, DictationState::Finalizing);
        indicator.set_state(IndicatorState::Finalizing).await;
    }
}

/// Route one orchestrator event: buffer `Final` segments (commit-only — never
/// `Snippet`/`Unstable` text) for coalesced insertion, render `Unstable`
/// hypotheses via the injector's preedit region when the opt-in is on (R9), and
/// drive the indicator via [`event_to_indicator`]. Advances
/// `Recording → Transcribing` on the first decoding event.
///
/// Committed text is buffered in [`CommitBuffer`] rather than inserted immediately:
/// consecutive `Final`s (a commit-on-finalize adapter emits the whole utterance
/// as a back-to-back burst) are joined and flushed as ONE `CommitText`. This is
/// essential because rapid successive `IBus` commits race and only the last one
/// lands in the target — the "only the last bit gets inserted" bug. Any
/// non-`Final` event (a `done`, a liveness ping between spaced streaming finals)
/// first flushes the buffer, so spaced finals still insert promptly and in
/// order.
///
/// Returns the utterance's [`Ending`], which this event may itself have
/// discovered: a target that refuses the flush has lost its lease, and nothing
/// after that - here or later - may be written.
pub(super) async fn route_event(
    event: OrchestratorEvent,
    target: &mut dyn Target,
    indicator: &mut dyn Indicator,
    state: &mut DictationState,
    flags: RouteFlags<'_>,
    utterance: &mut Utterance,
    held: &mut Held<'_>,
) -> Ending {
    let Utterance {
        buffer,
        drops,
        warning,
        serving,
    } = utterance;
    let RouteFlags {
        mut ending,
        preedit,
        unvoiced,
        warned,
    } = flags;
    // A non-Final event is a boundary: flush the buffered final burst as one
    // commit before handling it (so ordering with `done`/indicator holds).
    // Once the stop is asked for, the boundaries wait: whatever is left goes
    // in one commit when the session closes, as two commits a few ms apart
    // lose the first (mutter#5087). A failure is the last word, so it
    // flushes everything.
    let stopping = *state == DictationState::Finalizing;
    let failed = matches!(event, OrchestratorEvent::Error { .. });
    if !matches!(event, OrchestratorEvent::Final(_)) && (!stopping || failed) {
        let ready = if held.on && !failed {
            crate::hold::settled(&buffer.pending)
        } else {
            buffer.pending.len()
        };
        ending = ending.or(buffer
            .flush(target, ending.writes_allowed(), ready, held)
            .await);
    }

    if let OrchestratorEvent::Language(language) = &event {
        held.processor.heard_language(language);
    }
    if let OrchestratorEvent::Transcribing = event {
        if *state == DictationState::Recording {
            advance(state, DictationState::Transcribing);
        }
    }
    if let OrchestratorEvent::CaptureLost { fault } = &event {
        myna_core::info_log!(
            "ctrl",
            "capture lost, finishing with what it has: {}",
            fault.detail
        );
        enter_finalizing(state, indicator).await;
    }
    if let OrchestratorEvent::Ready = event {
        serving.get_or_insert(None);
    }
    if let OrchestratorEvent::Warning { code, notice } = &event {
        myna_core::info_log!("ctrl", "backend warning: {}", notice.detail);
        *serving = Some(Some(notice.headline.clone()));
        let key = code.clone().unwrap_or_else(|| notice.headline.clone());
        // Why no text came: told every time, not once per run.
        let explains_silence = code.as_deref() == Some(myna_core::WARNING_UNSUPPORTED_LANGUAGE);
        if warning.is_none() && (explains_silence || !warned.contains(&key)) {
            *warning = Some(PendingWarning {
                key,
                headline: notice.headline.clone(),
                explains_silence,
            });
        }
    }
    if let Some(indicator_state) = event_to_indicator(&event, *state) {
        indicator.set_state(indicator_state).await;
    }
    if matches!(event, OrchestratorEvent::AudioDropped) {
        drops.not_active += 1;
        indicator.set_audio_drops(drops.not_active).await;
    }
    if let OrchestratorEvent::Final(text) = &event {
        // Commit-only: stable committed text is buffered; unstable `Snippet`
        // never is (FR-012). The flush is where an ended utterance discards it
        // rather than landing it in the wrong surface (FR-014, SC-007), so
        // that the text dictated into a lost target is counted as dropped.
        myna_core::dbg_log!(
            "inject",
            "final(len={}) buffered; ending={ending:?}",
            text.chars().count()
        );
        buffer.push(text);
        held.tail.clear();
    }
    // A lone interjection ("Mm.", "\u{55ef}\u{3002}") a model hears in the room
    // before any voice has been is not a draft.
    let room_noise = |text: &str| unvoiced && crate::noise::lone_interjection(text);
    if let OrchestratorEvent::Unstable(text) = &event
        && !room_noise(text)
    {
        held.tail.clone_from(text);
        // Streaming preedit (R9, opt-in): show the volatile hypothesis in the
        // target's preedit region — replaced on each update, cleared by the
        // next `commit`. The flush above runs first, so any pending stable
        // burst is committed (which clears the old preedit) *before* the new
        // preedit tail is drawn after it. Never committed (FR-012); suppressed
        // with commits after focus-loss (FR-014); skipped unless enabled and
        // the backend has a real preedit region (`capabilities().preedit`).
        // Held text is read in the draft view instead.
        if preedit && !held.on && ending.writes_allowed() {
            myna_core::dbg_log!("inject", "preedit(len={})", text.chars().count());
            target.set_preedit(text).await;
        }
    }
    if held.on {
        let shown = if ending.writes_allowed() {
            buffer.pending.as_str()
        } else {
            ""
        };
        let tail = if ending.writes_allowed() {
            held.tail.as_str()
        } else {
            ""
        };
        held.draft.show(shown, tail).await;
    }
    ending
}

/// What holding text back for processing needs at each event: whether it
/// is held, what processes it, and where it is shown meanwhile.
pub(super) struct Held<'a> {
    pub(super) on: bool,
    pub(super) processor: &'a mut dyn Processor,
    pub(super) draft: &'a mut dyn DraftView,
    /// The recogniser's current guess after the held text.
    pub(super) tail: String,
    /// Text a lost field never received, for the record.
    pub(super) lost: String,
}

#[derive(Clone, Copy)]
pub(super) struct RouteFlags<'a> {
    pub(super) ending: Ending,
    pub(super) preedit: bool,
    /// The microphone is tapped and no voice has been heard in it yet.
    pub(super) unvoiced: bool,
    pub(super) warned: &'a BTreeSet<String>,
}

/// What one utterance accumulates as its events arrive, and what the terminal
/// disposition is then drawn from. Per utterance by construction: anything
/// carried over from the last one would read as this one's.
#[derive(Default)]
pub(super) struct Utterance {
    pub(super) buffer: CommitBuffer,
    pub(super) drops: AudioDrops,
    pub(super) warning: Option<PendingWarning>,
    /// How the model served this session: `None` until it is ready, then its
    /// latest warning's headline, if any. Unlike `warning`, never deduplicated.
    #[expect(
        clippy::option_option,
        reason = "distinguishes not-ready (None), ready-clean (Some(None)), and ready-warned (Some(Some(_)))"
    )]
    pub(super) serving: Option<Option<String>>,
}

/// A backend warning waiting for a completion to show it.
pub(super) struct PendingWarning {
    /// Its wire code, or its headline when it came without one.
    pub(super) key: String,
    pub(super) headline: String,
    /// The warning is the reason the transcript is empty, so it, not "No
    /// speech detected", is what a person is told.
    pub(super) explains_silence: bool,
}

/// Committed text buffered for coalesced insertion, for one utterance.
///
/// Consecutive `Final`s are joined here and inserted as ONE `CommitText`:
/// rapid successive `IBus` commits race and only the last one lands in the
/// target (the "only the last bit gets inserted" bug).
#[derive(Default)]
pub(super) struct CommitBuffer {
    /// Committed text not yet inserted.
    pub(super) pending: String,
    /// Whether this utterance has already inserted text. Streaming commits
    /// flush *separately* (spaced by liveness/unstable events), so a later
    /// flush needs a separator from the text already in the field.
    committed_any: bool,
    /// The last character inserted, for the separator before the next flush.
    last_inserted: Option<char>,
    /// Whether buffered text was discarded or refused (see [`Self::dropped`]).
    dropped: bool,
    /// How this utterance's pieces join.
    joiner: myna_core::join::Joiner,
}

impl CommitBuffer {
    /// Append stable committed text to the buffer.
    ///
    /// Whitespace-aware join: servers whose segments carry natural
    /// (leading-space) whitespace concatenate verbatim (contract I2);
    /// stripped-segment servers get a separator - never a double space.
    pub(super) fn push(&mut self, text: &str) {
        self.joiner.append(&mut self.pending, text);
    }

    /// Whether text this utterance produced reached no field: the ending
    /// disallowed the write, or the target refused it because its lease is
    /// gone. Other backend failures stay best-effort and are not counted here
    /// - a real delivery disposition for them is its own change.
    pub(super) fn dropped(&self) -> bool {
        self.dropped
    }

    /// Insert the buffered text as a single `CommitText`, then clear the
    /// buffer. A no-op when empty; when `allowed` is false it discards the
    /// text rather than inserting it, and records the drop.
    ///
    /// Returns [`Ending::FocusLost`] when the target refused the write because
    /// its lease is gone: the text never landed and the utterance must stop
    /// writing. Other backend failures stay best-effort - a real delivery
    /// disposition for them is its own change.
    ///
    /// The separator from already-inserted text is prepended here, but only
    /// when the buffered text doesn't carry its own leading whitespace
    /// (contract I2 servers) - never a double space. The first flush is
    /// separated from what the field already holds before the cursor, so a
    /// second dictation does not run on from the first.
    ///
    /// Only the first `ready` bytes go; held text goes through the processor
    /// on the way, and the rest stays buffered.
    pub(super) async fn flush(
        &mut self,
        target: &mut dyn Target,
        allowed: bool,
        ready: usize,
        held: &mut Held<'_>,
    ) -> Ending {
        if self.pending.is_empty() {
            return Ending::None;
        }
        if !allowed {
            crate::hold::append(&mut held.lost, &self.pending);
            self.pending.clear();
            self.dropped = true;
            return Ending::None;
        }
        let (mut text, passed) = if held.on {
            let rest = self.pending.split_off(ready);
            let heard = std::mem::replace(&mut self.pending, rest.trim_start().to_owned());
            if heard.trim().is_empty() {
                return Ending::None;
            }
            (held.processor.process(heard.trim().to_owned()).await, false)
        } else {
            (std::mem::take(&mut self.pending), true)
        };
        let separate = if self.committed_any {
            !(passed && self.joiner.spaced())
                && self
                    .last_inserted
                    .is_some_and(|before| crate::hold::continues_after(before, &text))
        } else {
            target
                .char_before_cursor()
                .is_some_and(|before| crate::hold::continues_after(before, &text))
        };
        if passed {
            // The record gets what this flush adds to the dictation: its
            // own text, after the space between flushes when there is one.
            let space = if separate && self.committed_any {
                " "
            } else {
                ""
            };
            held.processor.passed(&format!("{space}{text}"));
        }
        if !held.processor.types() || (held.on && text.trim().is_empty()) {
            return Ending::None;
        }
        if separate {
            text.insert(0, ' ');
        }
        let result = target.commit(&text).await;
        if result.is_ok() {
            self.last_inserted = text.chars().next_back().or(self.last_inserted);
            myna_core::dbg_log!(
                "inject",
                "committed {} chars: {:?}",
                text.chars().count(),
                text
            );
        }
        self.record(result)
    }

    pub(super) fn record(&mut self, result: Result<(), InjectError>) -> Ending {
        match result {
            Ok(()) => {
                self.committed_any = true;
                Ending::None
            }
            Err(InjectError::FocusLost) => {
                self.dropped = true;
                myna_core::info_log!("inject", "commit REFUSED: focus lost");
                Ending::FocusLost
            }
            Err(e) => {
                myna_core::info_log!("inject", "commit FAILED: {e}");
                Ending::None
            }
        }
    }
}

/// Mutable loop flags and accumulators owned by [`DesktopController::drive_utterance`].
pub(super) struct DriveState {
    pub(super) trigger_open: bool,
    pub(super) focus_open: bool,
    pub(super) ending: Ending,
    pub(super) utterance: Utterance,
    /// When a stop press takes effect, after the capture tail.
    pub(super) release_at: Option<tokio::time::Instant>,
}

impl DriveState {
    pub(super) fn new() -> Self {
        Self {
            trigger_open: true,
            focus_open: true,
            ending: Ending::None,
            utterance: Utterance::default(),
            release_at: None,
        }
    }
}

pub(super) async fn wait_cancel(cancel: Option<&Cancel>) {
    match cancel {
        Some(cancel) => cancel.wait().await,
        None => std::future::pending().await,
    }
}

pub(super) async fn handle_focus_event(
    event: Option<FocusEvent>,
    stop: &StopHandle,
    state: &mut DictationState,
    indicator: &mut dyn Indicator,
    trigger: &mut dyn Trigger,
    drive: &mut DriveState,
) {
    match event {
        Some(FocusEvent::FocusOut) => {
            myna_core::info_log!("ctrl", "FocusOut: suppressing further commits, finalizing");
            stop.stop();
            drive.ending = drive.ending.or(Ending::FocusLost);
            enter_finalizing(state, indicator).await;
            // A lost target ends this utterance; leave later edges
            // for the next session. We never read a matching edge
            // off `trigger` for this utterance's end (unlike a
            // normal Release, which IS that edge), so the
            // trigger's own press/release parity would otherwise
            // be left desynced from the controller's Idle state —
            // resync it now so the next physical hotkey press
            // delivers Press, not a swallowed stray Release
            // (manual test report, 2026-07-31: "have to press the
            // hotkey twice").
            trigger.resync().await;
            drive.trigger_open = false;
        }
        Some(FocusEvent::TargetGone) => {
            myna_core::info_log!("ctrl", "TargetGone: cancelling utterance");
            stop.stop();
            drive.ending = drive.ending.or(Ending::TargetGone);
            // Same trigger-parity resync as FocusOut, above.
            trigger.resync().await;
            drive.trigger_open = false;
        }
        None => drive.focus_open = false,
    }
}

/// The stop press takes effect: capture ends and the utterance finalizes.
pub(super) async fn finish_release(
    stop: &StopHandle,
    state: &mut DictationState,
    indicator: &mut dyn Indicator,
) {
    myna_core::info_log!("ctrl", "release: graceful stop, finalizing");
    myna_core::zone::mark("ctrl.stop_called");
    stop.stop();
    enter_finalizing(state, indicator).await;
}

/// How capture goes on after a release: up to `cap`, and with a `quiet`, no
/// longer than it takes the input to have been quiet that long.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tail {
    pub(super) cap: std::time::Duration,
    pub(super) quiet: std::time::Duration,
}

impl Tail {
    /// Whether the input has been quiet long enough that the tail has
    /// nothing left to catch. Never, without a `quiet`.
    pub(super) fn quiet_enough(self, stats: &myna_audio::AudioStats) -> bool {
        let since_sound = stats
            .captured
            .saturating_sub(stats.last_sound.unwrap_or(std::time::Duration::ZERO));
        !self.quiet.is_zero() && since_sound >= self.quiet
    }
}

/// The tail a release gets: none when the input was already quiet, else the cap.
pub(super) fn release_tail(
    tail: Tail,
    heard: Option<&myna_audio::AudioStats>,
) -> std::time::Duration {
    if heard.is_some_and(|stats| tail.quiet_enough(stats)) {
        std::time::Duration::ZERO
    } else {
        tail.cap
    }
}

pub(super) async fn handle_trigger_edge(
    edge: Option<TriggerEdge>,
    target: &mut dyn Target,
    stop: &StopHandle,
    state: &mut DictationState,
    indicator: &mut dyn Indicator,
    drive: &mut DriveState,
    tail: std::time::Duration,
) {
    if edge.is_some() {
        // The key that sent it may have taken focus briefly.
        target.activated();
    }
    match edge {
        Some(TriggerEdge::Release) => {
            myna_core::zone::mark("ctrl.release_edge");
            // Stop reading the trigger for this utterance: any
            // further edges (the next push-to-talk cycle) belong to
            // the next session, not this finalizing one.
            drive.trigger_open = false;
            if tail.is_zero() {
                finish_release(stop, state, indicator).await;
            } else {
                // The session keeps listening, and the stop cue (which
                // follows Finalizing) waits, so it is not in the tail.
                drive.release_at = Some(tokio::time::Instant::now() + tail);
            }
        }
        Some(TriggerEdge::Press) => {} // ignore an extra press while recording
        None => {
            drive.trigger_open = false;
            stop.stop();
            enter_finalizing(state, indicator).await;
        }
    }
}

pub(super) async fn handle_auto_stop(
    stop: &StopHandle,
    state: &mut DictationState,
    indicator: &mut dyn Indicator,
    trigger: &mut dyn Trigger,
    trigger_open: &mut bool,
    stats_open: &mut bool,
) {
    myna_core::info_log!("ctrl", "silence timeout: graceful stop, finalizing");
    stop.stop();
    enter_finalizing(state, indicator).await;
    trigger.resync().await;
    *trigger_open = false;
    *stats_open = false;
}

/// The machine slept under a live utterance: what was captured before is
/// finalised and typed, the microphone and the backend are let go, and the
/// next press starts afresh.
pub(super) async fn handle_sleep(
    stop: &StopHandle,
    state: &mut DictationState,
    indicator: &mut dyn Indicator,
    trigger: &mut dyn Trigger,
    trigger_open: &mut bool,
    stats_open: &mut bool,
) {
    myna_core::info_log!("ctrl", "the machine slept: graceful stop, finalizing");
    stop.stop();
    enter_finalizing(state, indicator).await;
    trigger.resync().await;
    *trigger_open = false;
    *stats_open = false;
}

/// Every buffered byte, typed as heard: the streaming flush tests drive.
#[cfg(test)]
impl CommitBuffer {
    pub(super) async fn flush_all(&mut self, target: &mut dyn Target, allowed: bool) -> Ending {
        let mut held = Held {
            on: false,
            processor: &mut crate::pipeline::Unprocessed,
            draft: &mut crate::hold::NoDraftView,
            tail: String::new(),
            lost: String::new(),
        };
        let all = self.pending.len();
        self.flush(target, allowed, all, &mut held).await
    }
}
