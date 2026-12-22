//! Pure dictation state, indicator mapping, input quality, auto-stop policy,
//! and session seam types for [`super::DesktopController`].

use std::time::Duration;

use async_trait::async_trait;
use futures_util::stream::{BoxStream, StreamExt};
use gettextrs::gettext;
use tokio::sync::{mpsc, watch};

use myna_audio::AudioStats;
use myna_orchestrator::{BackendError, OrchestratorEvent, SessionOutcome, StopHandle, TextSink};

use crate::indicator::IndicatorState;
use myna_platform_linux::inject::{FocusEvent, InjectError, Support, Target};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationState {
    /// No capture; waiting for a `Press`.
    Idle,
    /// Acquiring target + mic + inference session.
    Starting,
    /// Capturing; audio streaming; awaiting/receiving events.
    Recording,
    /// Inference decoding (may overlap Recording in streaming).
    Transcribing,
    /// `Release` seen; no new audio; awaiting the terminal event.
    Finalizing,
    /// Terminal event received; committed text done.
    Completed,
    /// Session aborted (focus lost / target gone / user cancel).
    Cancelled,
    /// Unrecoverable failure; user feedback owed.
    Error,
}

impl DictationState {
    /// Whether `self → to` is a legal transition (data-model.md state model).
    /// Anything else is a controller bug — [`advance`] panics on it, and the
    /// legal/illegal tables are asserted in tests (T005).
    pub fn can_transition(self, to: DictationState) -> bool {
        use DictationState::{
            Cancelled, Completed, Error, Finalizing, Idle, Recording, Starting, Transcribing,
        };
        matches!(
            (self, to),
            (Idle, Starting)
                | (Starting, Recording | Cancelled | Error | Idle)
                | (Recording, Transcribing | Finalizing | Cancelled | Error)
                | (Transcribing, Recording | Finalizing | Cancelled | Error)
                | (Finalizing, Completed | Cancelled | Error)
                | (Completed | Cancelled | Error, Idle)
        )
    }
}

/// Advance `state` to `to`, panicking on an illegal transition (a controller
/// bug — the state model is a contract, not advice).
pub(super) fn advance(state: &mut DictationState, to: DictationState) {
    assert!(
        state.can_transition(to),
        "illegal dictation-state transition {:?} → {:?}",
        *state,
        to
    );
    *state = to;
}

// ── OrchestratorEvent → IndicatorState mapping (T009) ──────────────────────────

/// Map an [`OrchestratorEvent`] to the [`IndicatorState`] it should show, or
/// `None` when the event drives no indicator change (commit-only text events).
///
/// `Loading`/`Ready` both show `Recording` (a cold load is "listening, warming
/// up"); `Done` hides the indicator unless nothing was captured (see
/// [`completion_indicator_state`]); an `Error` shows its message.
/// `Snippet`/`Final` carry transcript text and never touch the indicator
/// (privacy, N8). The `Finalizing` state is controller-driven — set on the
/// `Release`/focus-out edge, not derivable from an event — so it has no row
/// here (see [`DesktopController`]).
///
/// **`Transcribing` maps to `Recording` (listening).** Streaming / re-decode
/// adapters emit `transcribing` progress *while the key is still held and the
/// user is still speaking* — projecting that to the UI flips the indicator to
/// the "working" look mid-utterance, which reads wrong in push-to-talk. The
/// visible phase is trigger-driven: `Recording` (listening) while held,
/// `Finalizing` (finishing) after release. The internal
/// `DictationState::Transcribing` still advances (see [`route_event`]); it just
/// isn't projected to the indicator during capture. Lifecycle: Recording →
/// [release] → Finalizing → Hidden (or, since 2026-07-30, a recoverable
/// `notice` — see below).
///
/// `state` is the controller's *current* `DictationState` at the moment this
/// event is being routed (after any state advance `route_event` itself makes
/// for this same event). `Loading`/`Ready`/`Transcribing` only project
/// `Recording` while `state` is still `Recording` or `Transcribing` — i.e.
/// while actually still capturing. Regression (manual test report,
/// 2026-07-31): a `Transcribing` liveness ping can arrive in the event
/// channel just *after* a `Release`/`FocusOut` has already moved `state` to
/// `Finalizing` (the adapter's progress ping and the release edge race, and
/// `events_rx.recv()` is polled with priority over the trigger/focus edges —
/// see the `biased` select in [`DesktopController::run_one_utterance`]).
/// Without this guard, that stale ping unconditionally remapped to
/// `Recording`, briefly clobbering the correct `Finalizing` indicator state
/// with a spurious `finalizing → recording → idle` flicker at the *end* of
/// every utterance. `Loading`/`Ready` are guarded the same way — while less
/// likely to race this way in practice, the same staleness argument applies.
/// Map an [`OrchestratorEvent`] to the [`IndicatorState`] it should show, or
/// `None` when the event drives no live indicator change.
///
/// `Loading`/`Ready`/`Transcribing` show `Recording` only while `state` is
/// still `Recording` or `Transcribing` (a post-release ping must not clobber
/// `Finalizing`). `Done` waits for [`DesktopController::run_one_utterance`] to
/// release the target first so any commit held for an unresolved blip settles
/// before the completion state is published.
pub fn event_to_indicator(
    event: &OrchestratorEvent,
    state: DictationState,
) -> Option<IndicatorState> {
    let still_listening = matches!(
        state,
        DictationState::Recording | DictationState::Transcribing
    );
    match event {
        OrchestratorEvent::Loading | OrchestratorEvent::Ready | OrchestratorEvent::Transcribing => {
            still_listening.then_some(IndicatorState::Recording)
        }
        OrchestratorEvent::Error { failure, .. } => {
            Some(IndicatorState::critical(failure.headline.clone()))
        }
        OrchestratorEvent::Done(_)
        | OrchestratorEvent::Language(_)
        | OrchestratorEvent::Snippet(_)
        | OrchestratorEvent::Final(_)
        | OrchestratorEvent::Segments(_)
        | OrchestratorEvent::Unstable(_)
        | OrchestratorEvent::CaptureLost { .. }
        | OrchestratorEvent::Warning { .. }
        | OrchestratorEvent::AudioDropped => None,
    }
}

/// The indicator state for a completed session's transcript.
///
/// Dropped text (refused on `commit` or lost when a held blip expired at
/// `release`), and an empty transcript after a focus loss, report "Focus lost";
/// an unended empty transcript reports "No speech detected", unless a warning
/// `explains_silence`; otherwise any
/// unshown backend warning outranks the noise notice, and a clean insertion
/// hides the indicator.
pub fn completion_indicator_state(
    transcript: &str,
    delivery: Delivery,
    quality: InputQuality,
    warning: Option<&str>,
    explains_silence: bool,
) -> IndicatorState {
    match (delivery, transcript.trim().is_empty()) {
        (Delivery::Dropped, _) | (Delivery::FocusLost, true) => {
            IndicatorState::recoverable(gettext("Focus lost"))
        }
        (_, true) => match warning {
            Some(headline) if explains_silence => IndicatorState::recoverable(headline),
            _ => IndicatorState::recoverable(gettext("No speech detected")),
        },
        _ => match warning {
            Some(headline) => IndicatorState::recoverable(headline),
            None if quality == InputQuality::Noisy => {
                IndicatorState::recoverable(gettext("Background noise is high"))
            }
            None => IndicatorState::Hidden,
        },
    }
}

/// What became of the text one utterance produced. The [`Target`] is the
/// authority on whether a write landed; this is the controller's record of
/// its answers, and the completion notice is drawn from it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Delivery {
    /// Everything the session produced was written into the target.
    #[default]
    Landed,
    /// Focus left the target; whatever it had already written stands.
    FocusLost,
    /// Committed text reached no field: the target refused it, or it was
    /// discarded once the target stopped being ours.
    Dropped,
}

// ── Input quality ─────────────────────────────────────────────────────────────

/// The capture's verdict on the microphone input, read off the stats tap once
/// a session has ended. Energy statistics only, never samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputQuality {
    Ok,
    /// Noise sits close enough under the speech to cost the models words.
    Noisy,
}

/// Below this speech-band SNR the input is noisy: where every backend's WER
/// has started to climb.
pub const MIN_SNR_DB: f32 = 10.0;

/// Classify a session's input from its final stats snapshot. No estimate
/// (under half a second of sound, or a silent input) is nothing to judge:
/// the empty transcript already says "No speech detected".
pub fn input_quality(stats: &AudioStats) -> InputQuality {
    match stats.snr_db {
        Some(snr) if snr < MIN_SNR_DB => InputQuality::Noisy,
        _ => InputQuality::Ok,
    }
}

/// The verdict for a session: `Ok` where there was no capture to judge, since
/// a closed tap still holds the default snapshot.
pub(super) fn quality_of(stats: &watch::Receiver<AudioStats>) -> InputQuality {
    input_quality(&stats.borrow())
}

// ── Auto-stop ─────────────────────────────────────────────────────────────────

/// When the controller ends a session on its own. Toggle activation has no
/// release edge: a forgotten session would otherwise stream the room until
/// focus moves. Hold-to-talk keeps the key as the whole authority and runs
/// with the policy off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoStop {
    /// Finalize once this much captured audio has passed since voice was
    /// last heard (or since the start, if it never was). Zero = never.
    pub silence: Duration,
}

impl AutoStop {
    /// Hold-to-talk: never.
    pub fn off() -> Self {
        Self::default()
    }

    /// Toggle: the user's silence timeout, zero = never.
    pub fn toggle(silence: Duration) -> Self {
        Self { silence }
    }
}

/// Whether `policy` says this session is over, given the latest stats.
/// Measured in captured audio, so a device that stops delivering (already
/// its own fault, in capture) cannot look like a silent user.
pub fn auto_stop_due(stats: &AudioStats, policy: AutoStop) -> bool {
    let since_voice = stats
        .captured
        .saturating_sub(stats.last_voice.unwrap_or(Duration::ZERO));
    policy.silence > Duration::ZERO && since_voice >= policy.silence
}

/// A tap for a session that never opened the microphone: never polled, and
/// its snapshot is the default, which classifies as `Ok`.
pub(super) fn closed_tap() -> watch::Receiver<AudioStats> {
    watch::channel(AudioStats::default()).1
}

// ── Session seam ───────────────────────────────────────────────────────────────

/// A single running dictation utterance: the boxed future of
/// `run_dictation` (capture + inference), forwarding events on the channel the
/// factory was handed.
pub type SessionRun =
    futures_util::future::BoxFuture<'static, Result<SessionOutcome, BackendError>>;

/// One started utterance: the running future, the [`StopHandle`] that ends
/// capture early (Release / focus-out → graceful finalize), and the capture
/// stats tap when there is capture to observe (a session that failed before
/// opening the microphone has none).
pub struct Session {
    pub run: SessionRun,
    pub stop: StopHandle,
    pub stats: Option<watch::Receiver<AudioStats>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

/// A session with nothing to observe, so every existing factory - and every
/// test that never looks at audio - keeps returning the bare pair.
impl From<(SessionRun, StopHandle)> for Session {
    fn from((run, stop): (SessionRun, StopHandle)) -> Self {
        Self {
            run,
            stop,
            stats: None,
        }
    }
}

/// Builds one dictation utterance per Press (fresh backend + capture source).
/// The controller never starts a session - hence never captures audio -
/// outside a Press→Release window (FR-004).
pub trait SessionFactory: Send {
    fn start(&mut self, events: mpsc::Sender<OrchestratorEvent>) -> Session;
}

impl<F, S> SessionFactory for F
where
    F: FnMut(mpsc::Sender<OrchestratorEvent>) -> S + Send,
    S: Into<Session>,
{
    fn start(&mut self, events: mpsc::Sender<OrchestratorEvent>) -> Session {
        (self)(events).into()
    }
}

/// A [`TextSink`] that forwards every orchestrator event onto a channel — the
/// adapter between `run_dictation` (which owns its sink) and the controller's
/// select loop (which routes events to the injector/indicator).
#[derive(Debug)]
pub struct ChannelSink(pub mpsc::Sender<OrchestratorEvent>);

#[async_trait]
impl TextSink for ChannelSink {
    async fn emit(&mut self, event: OrchestratorEvent) {
        if self.0.send(event).await.is_err() {
            myna_core::dbg_log!("controller", "orchestrator event receiver dropped");
        }
    }
}

/// The target of a dictation that types nowhere: it never loses focus.
#[derive(Debug)]
pub(super) struct Detached;

#[async_trait]
impl Target for Detached {
    async fn commit(&mut self, _text: &str) -> Result<(), InjectError> {
        Ok(())
    }

    fn focus_events(&self) -> BoxStream<'static, FocusEvent> {
        futures_util::stream::pending().boxed()
    }

    async fn release(self: Box<Self>) -> Result<(), InjectError> {
        Ok(())
    }
}

// ── Ending ────────────────────────────────────────────────────────────────────

/// Why one utterance stopped writing into its target, if anything has. The
/// [`Target`] itself is the authority on whether a write lands; this is the
/// controller's record of why it stopped asking, and it decides three things:
/// whether output is still attempted, what the completion says about the text
/// (see [`Ending::delivery`]), and whether the utterance ends cancelled.
///
/// The gravest reason wins (see [`Ending::or`]): once the target is gone it
/// stays gone, however the loss was first noticed. A normal Release ends
/// nothing - the commit-drain tail is still ours to insert.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Ending {
    /// Still writing: the target owns the field.
    #[default]
    None,
    /// Focus left the target, so further text would land in the wrong surface
    /// (FR-014/FR-022, SC-007). Text dropped that way, and an empty transcript
    /// after it, read "Focus lost" rather than misreporting a cut-short
    /// session as silence (manual test report, 2026-07-31).
    FocusLost,
    /// The target's window is gone: cancel and say so. Deliberately not
    /// `FocusLost` - it has its own "dictation target closed" message.
    TargetGone,
    /// The user gave the dictation up with Escape: nothing more is typed or
    /// delivered, and the text still held is only kept in the record.
    Cancelled,
}

impl Ending {
    /// Whether the target may still be written to.
    pub(super) fn writes_allowed(self) -> bool {
        self == Ending::None
    }

    /// What the completion should say about this utterance's text, given
    /// whether any of it was dropped (see [`CommitBuffer::dropped`]). Dropped
    /// text outranks the reason the utterance ended: it reached no field
    /// however the target was lost.
    pub(super) fn delivery(self, dropped: bool) -> Delivery {
        match (self, dropped) {
            (_, true) => Delivery::Dropped,
            (Ending::FocusLost, false) => Delivery::FocusLost,
            _ => Delivery::Landed,
        }
    }

    /// Record a reason for ending, keeping the gravest of the two.
    pub(super) fn or(self, reason: Ending) -> Ending {
        self.max(reason)
    }
}

/// Why [`DesktopController::run`] returned. Either way no dictation is under
/// way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunEnd {
    /// The trigger is exhausted (stdin EOF, shortcut unbound).
    TriggerClosed,
    /// The process asked to be replaced (see
    /// [`DesktopControllerBuilder::retire_when`]).
    Retired,
}

/// How long the controller stays idle before it retires, so the notice a
/// dictation ended with is still seen.
pub const RETIRE_AFTER_IDLE: Duration = Duration::from_secs(3);

/// This session's accept-gate drop count, published as it changes.
///
/// Cumulative per session, so a reader that samples late still sees the whole
/// utterance's total rather than whatever happened since it last looked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioDrops {
    pub not_active: u64,
}

/// D4: whether to dictate where the backend cannot tell a secure field from
/// any other. Yes, as into an `IBus` field that sends no content type; refusing
/// would refuse every field such a backend sees. The one place to change it.
pub(super) fn dictates_into(detection: Support) -> bool {
    match detection {
        Support::Supported | Support::Unknown => true,
    }
}

/// What the user is told about an [`InjectError`]: wording is the caller's,
/// translated through the desktop gettext domain.
pub(super) trait Headline {
    fn headline(&self) -> String;
}

impl Headline for InjectError {
    fn headline(&self) -> String {
        match self {
            InjectError::SecureField => gettext("Password field skipped"),
            InjectError::NoTarget => gettext("No text field focused"),
            InjectError::FocusLost => gettext("Focus lost"),
            InjectError::Unavailable(_) => gettext("Typing unavailable"),
            InjectError::Backend(_) => gettext("Typing failed"),
        }
    }
}

/// Ensure we are in `Finalizing` before completing (a clip that plays out
/// without an explicit Release still passes through Finalizing).
pub(super) fn ensure_finalizing(state: &mut DictationState) {
    if matches!(
        *state,
        DictationState::Recording | DictationState::Transcribing
    ) {
        advance(state, DictationState::Finalizing);
    }
}

/// Move to a terminal state (`Completed`/`Cancelled`/`Error`) from wherever the
/// session ended, passing through `Finalizing` if still active.
pub(super) fn finalize_state(state: &mut DictationState, terminal: DictationState) {
    match terminal {
        DictationState::Completed => {
            ensure_finalizing(state);
            advance(state, DictationState::Completed);
        }
        DictationState::Cancelled | DictationState::Error => {
            advance(state, terminal);
        }
        DictationState::Idle
        | DictationState::Starting
        | DictationState::Recording
        | DictationState::Transcribing
        | DictationState::Finalizing => unreachable!("finalize_state expects a terminal state"),
    }
}
