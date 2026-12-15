//! The desktop session controller — owns the multi-session push-to-talk
//! lifecycle, composing the three boundary seams ([`Trigger`], [`Injector`],
//! [`Indicator`])
//!
//! It is the production analogue of `runner::run_dictation`, specialized for
//! the desktop: a persistent loop that, per hotkey Press, acquires the focused
//! target, runs one utterance, routes committed transcripts to the injector and
//! liveness to the indicator, and returns to Idle on Release / focus-loss /
//! terminal event — never capturing audio outside an active session
//! (FR-004).
//!
//! Everything here is hermetic: the boundaries are trait objects, so tests
//! drive the whole lifecycle with mocks (no D-Bus / input method / display).
//! Text input is reached only through `myna_platform::text_input` and the
//! capabilities a backend reports.

use std::collections::BTreeSet;
use std::time::Duration;

use futures_util::stream::{BoxStream, StreamExt};
use gettextrs::gettext;
use myna_audio::AudioStats;
use tokio::sync::{mpsc, watch};

use crate::hold::{DraftView, NoDraftView};
use crate::indicator::{Indicator, IndicatorState, InputLevels};
use crate::live::Live;
use crate::process::pipeline::{Processor, Unprocessed};
use async_trait::async_trait;
use myna_orchestrator::{
    BackendError, OrchestratorEvent, SessionOutcome, StopHandle, TextSink, Trigger, TriggerEdge,
};
use myna_platform::text_input::{FocusEvent, InjectError, Injector, Support, Target};
use myna_settings::history;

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
        use DictationState::*;
        matches!(
            (self, to),
            (Idle, Starting)
                | (Starting, Recording)
                | (Starting, Cancelled)
                | (Starting, Error)
                | (Starting, Idle)
                | (Recording, Transcribing)
                | (Recording, Finalizing)
                | (Recording, Cancelled)
                | (Recording, Error)
                | (Transcribing, Recording)
                | (Transcribing, Finalizing)
                | (Transcribing, Cancelled)
                | (Transcribing, Error)
                | (Finalizing, Completed)
                | (Finalizing, Cancelled)
                | (Finalizing, Error)
                | (Completed, Idle)
                | (Cancelled, Idle)
                | (Error, Idle)
        )
    }
}

/// Advance `state` to `to`, panicking on an illegal transition (a controller
/// bug — the state model is a contract, not advice).
fn advance(state: &mut DictationState, to: DictationState) {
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
/// an unended empty transcript reports "No speech detected"; otherwise any
/// unshown backend warning outranks the noise notice, and a clean insertion
/// hides the indicator.
pub fn completion_indicator_state(
    transcript: &str,
    delivery: Delivery,
    quality: InputQuality,
    warning: Option<&str>,
) -> IndicatorState {
    match (delivery, transcript.trim().is_empty()) {
        (Delivery::Dropped, _) | (Delivery::FocusLost, true) => {
            IndicatorState::recoverable(gettext("Focus lost"))
        }
        (_, true) => IndicatorState::recoverable(gettext("No speech detected")),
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
fn quality_of(stats: &watch::Receiver<AudioStats>) -> InputQuality {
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
fn closed_tap() -> watch::Receiver<AudioStats> {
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
struct Detached;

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
enum Ending {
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
    fn writes_allowed(self) -> bool {
        self == Ending::None
    }

    /// What the completion should say about this utterance's text, given
    /// whether any of it was dropped (see [`CommitBuffer::dropped`]). Dropped
    /// text outranks the reason the utterance ended: it reached no field
    /// however the target was lost.
    fn delivery(self, dropped: bool) -> Delivery {
        match (self, dropped) {
            (_, true) => Delivery::Dropped,
            (Ending::FocusLost, false) => Delivery::FocusLost,
            _ => Delivery::Landed,
        }
    }

    /// Record a reason for ending, keeping the gravest of the two.
    fn or(self, reason: Ending) -> Ending {
        self.max(reason)
    }
}

// ── Controller ─────────────────────────────────────────────────────────────────

/// The desktop session controller. Build with [`DesktopController::builder`].
pub struct DesktopController {
    trigger: Box<dyn Trigger>,
    injector: Box<dyn Injector>,
    indicator: Box<dyn Indicator>,
    session: Box<dyn SessionFactory>,
    state: DictationState,
    /// Opt-in (R9): route `Unstable` hypotheses to the injector's preedit
    /// region. Default false — commit-only (FR-012). Live, because the user
    /// can change the streaming mode it follows from without restarting the
    /// daemon; read per event, so a change lands mid-utterance.
    preedit: Live<bool>,
    /// Policy-driven session end (see [`AutoStop`]). Live for the same
    /// reason: the silence timeout is a user setting.
    auto_stop: Live<AutoStop>,
    /// The backend warnings already shown, by code: each condition outlasts
    /// the utterance that reported it, so one notice per run says it.
    warned: BTreeSet<String>,
    processor: Box<dyn Processor>,
    draft: Box<dyn DraftView>,
    retire: Option<watch::Receiver<bool>>,
}

impl std::fmt::Debug for DesktopController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopController").finish_non_exhaustive()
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

/// Return once `retire` has held true for [`RETIRE_AFTER_IDLE`] from now.
async fn retirement(retire: &mut Option<watch::Receiver<bool>>) {
    if let Some(retire) = retire {
        while retire.wait_for(|retire| *retire).await.is_ok() {
            tokio::select! {
                () = tokio::time::sleep(RETIRE_AFTER_IDLE) => return,
                changed = retire.changed() => if changed.is_err() {
                    break;
                },
            }
        }
    }
    std::future::pending::<()>().await;
}

/// This session's accept-gate drop count, published as it changes.
///
/// Cumulative per session, so a reader that samples late still sees the whole
/// utterance's total rather than whatever happened since it last looked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioDrops {
    pub not_active: u64,
}

/// Builder for [`DesktopController`] — injects the three boundaries + a session
/// factory (mocks in tests, the control socket and a text input backend in the
/// binary).
#[derive(Default)]
pub struct DesktopControllerBuilder {
    trigger: Option<Box<dyn Trigger>>,
    injector: Option<Box<dyn Injector>>,
    indicator: Option<Box<dyn Indicator>>,
    session: Option<Box<dyn SessionFactory>>,
    preedit: Live<bool>,
    auto_stop: Live<AutoStop>,
    processor: Option<Box<dyn Processor>>,
    draft: Option<Box<dyn DraftView>>,
    retire: Option<watch::Receiver<bool>>,
}

impl std::fmt::Debug for DesktopControllerBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopControllerBuilder")
            .finish_non_exhaustive()
    }
}

impl DesktopControllerBuilder {
    #[must_use]
    pub fn trigger(mut self, trigger: impl Trigger + 'static) -> Self {
        self.trigger = Some(Box::new(trigger));
        self
    }

    #[must_use]
    pub fn injector(mut self, injector: impl Injector + 'static) -> Self {
        self.injector = Some(Box::new(injector));
        self
    }

    #[must_use]
    pub fn indicator(mut self, indicator: impl Indicator + 'static) -> Self {
        self.indicator = Some(Box::new(indicator));
        self
    }

    #[must_use]
    pub fn session(mut self, session: impl SessionFactory + 'static) -> Self {
        self.session = Some(Box::new(session));
        self
    }

    /// Enable streaming preedit (R9): `Unstable` hypotheses are rendered in
    /// the target's preedit region (volatile, replaced per update, cleared by
    /// the next commit) when the injector's capabilities include preedit. Off by default
    /// — the commit-only guarantee (FR-012) holds unless explicitly relaxed.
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

    /// Process text on its way to the field. By default it is typed as heard.
    #[must_use]
    pub fn processor(mut self, processor: impl Processor + 'static) -> Self {
        self.processor = Some(Box::new(processor));
        self
    }

    /// End [`DesktopController::run`] once `retire` has held true while
    /// idle. Never by default.
    #[must_use]
    pub fn retire_when(mut self, retire: watch::Receiver<bool>) -> Self {
        self.retire = Some(retire);
        self
    }

    /// Where text held back for processing is shown. Nowhere by default.
    #[must_use]
    pub fn draft(mut self, view: impl DraftView + 'static) -> Self {
        self.draft = Some(Box::new(view));
        self
    }

    /// Finish the controller. Panics if any boundary is missing (a wiring bug).
    #[expect(
        clippy::expect_used,
        reason = "builder contract: missing boundary is a caller wiring bug"
    )]
    pub fn build(self) -> DesktopController {
        DesktopController {
            trigger: self.trigger.expect("DesktopController needs a Trigger"),
            injector: self.injector.expect("DesktopController needs an Injector"),
            indicator: self
                .indicator
                .expect("DesktopController needs an Indicator"),
            session: self
                .session
                .expect("DesktopController needs a SessionFactory"),
            state: DictationState::Idle,
            preedit: self.preedit,
            auto_stop: self.auto_stop,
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
                    Some(TriggerEdge::Release) => continue,
                    None => return RunEnd::TriggerClosed,
                }
            }
            self.run_one_utterance().await;
        }
    }

    /// Run exactly one Press→(Release|terminal|focus-loss) utterance.
    #[expect(
        clippy::too_many_lines,
        reason = "pre-existing long function; tracked for burn-down in split-desktop-monoliths"
    )]
    async fn run_one_utterance(&mut self) {
        advance(&mut self.state, DictationState::Starting);
        myna_core::info_log!("ctrl", "press: starting utterance");

        // Read before the field: a setup that does not type needs none, so
        // no focused field, secure field or focus move can touch it.
        self.processor.prepare();
        let types = self.processor.types();
        let capabilities = self.injector.capabilities();
        if types && !dictates_into(capabilities.secure_field_detection) {
            self.abort_before_capture(InjectError::SecureField).await;
            return;
        }
        // Acquire the target focused *now*. Secure/no-target/unavailable →
        // surface an error and abort without ever capturing audio (FR-021/023).
        let mut target: Box<dyn Target> = if types {
            match self.injector.acquire().await {
                Ok(target) => target,
                Err(err) => {
                    self.abort_before_capture(err).await;
                    return;
                }
            }
        } else {
            Box::new(Detached)
        };

        // Own the focus stream so we can select on it while still driving the
        // target (`commit`/`release`) - the stream is `'static`.
        let mut focus: BoxStream<'static, FocusEvent> = target.focus_events();

        // Start the session (capture begins at press, inside the factory).
        let (events_tx, mut events_rx) = mpsc::channel::<OrchestratorEvent>(64);
        let Session { run, stop, stats } = self.session.start(events_tx);
        // Policed only while capture is live; a session that never opened the
        // microphone has nothing to police and must not even wake the loop.
        let (mut stats, mut stats_open) = match stats {
            Some(stats) => (stats, true),
            None => (closed_tap(), false),
        };

        advance(&mut self.state, DictationState::Recording);
        self.indicator.set_state(IndicatorState::Recording).await;

        // Reborrow disjoint fields as locals so the select loop can poll the
        // trigger/focus futures and route to the target/indicator without
        // aliasing `self`.
        let supports_preedit = capabilities.preedit;
        let cancel = self.processor.cancel();
        let indicator = &mut self.indicator;
        let trigger = &mut self.trigger;
        let state = &mut self.state;
        // Cloned handle, not a value: read at each event below so a settings
        // change mid-utterance is honored by the next hypothesis rather than
        // at the next press.
        let preedit = self.preedit.clone();
        let auto_stop = self.auto_stop.clone();
        let warned = &self.warned;
        // A graph switched mid-dictation applies from the next press.
        // Without one, text is typed as heard, as it arrives.
        let mut held = Held {
            on: self.processor.holds(),
            processor: self.processor.as_mut(),
            draft: self.draft.as_mut(),
            tail: String::new(),
            lost: String::new(),
        };

        tokio::pin!(run);
        let mut trigger_open = true;
        let mut cancelled = false;
        let mut focus_open = true;
        let mut events_open = true;
        // Why this utterance stopped writing, once something has (see
        // [`Ending`]).
        let mut ending = Ending::None;
        // Per utterance: text, drops and a capture fault carried over from the
        // last one would read as this one's (see [`Utterance`]).
        let mut utterance = Utterance::default();
        // The session's result, once it has one. Its queued events are drained
        // by this same loop afterwards, so the focus arm still guards every
        // write; the trigger and stats arms shut off instead, because an edge
        // arriving during the drain belongs to the next utterance.
        let mut done: Option<Result<SessionOutcome, BackendError>> = None;

        let outcome = loop {
            // Both sides are finished: the session has its result and its
            // event queue is closed and empty.
            if !events_open {
                if let Some(result) = done.take() {
                    break result;
                }
            }
            tokio::select! {
                biased;
                // `FocusOut`/`TargetGone` must be observed before the trigger's
                // next edge: the `focus_out_protection_holds_for_every_utterance`
                // regression showed a second `Press` being consumed inside the
                // first utterance when the order was random, losing the next
                // utterance's `Press`.  Biasing `focus` → `trigger` preserves
                // that precedence without re-introducing the original portal
                // latency bug (which was `events_rx` starving `trigger` when
                // `events_rx` was first).  Now `focus`/`trigger` are checked
                // before the hot `events_rx` (Transcribing pings at 15-20 Hz),
                // so press→release latency is not starved, while the
                // `still_listening` guard in `event_to_indicator` handles stale
                // post-release pings without requiring event ordering.
                fe = focus.next(), if focus_open => match fe {
                    Some(FocusEvent::FocusOut) => {
                        myna_core::info_log!("ctrl", "FocusOut: suppressing further commits, finalizing");
                        stop.stop();
                        ending = ending.or(Ending::FocusLost);
                        enter_finalizing(state, indicator.as_mut()).await;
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
                        trigger_open = false;
                    }
                    Some(FocusEvent::TargetGone) => {
                        myna_core::info_log!("ctrl", "TargetGone: cancelling utterance");
                        stop.stop();
                        ending = ending.or(Ending::TargetGone);
                        // Same trigger-parity resync as FocusOut, above.
                        trigger.resync().await;
                        trigger_open = false;
                    }
                    None => focus_open = false,
                },
                // Escape twice: the microphone closes and nothing more is
                // typed. Like a lost target, no edge ends this utterance,
                // so the trigger's parity is resynced.
                () = async {
                    match &cancel {
                        Some(cancel) => cancel.wait().await,
                        None => std::future::pending().await,
                    }
                }, if !cancelled => {
                    myna_core::info_log!("ctrl", "cancelled with Escape");
                    cancelled = true;
                    stop.stop();
                    ending = ending.or(Ending::Cancelled);
                    enter_finalizing(state, indicator.as_mut()).await;
                    trigger.resync().await;
                    trigger_open = false;
                }
                // A trigger edge: `Release` finalizes (graceful stop); a `None`
                // means the trigger ended — stop capture and quit after.
                edge = trigger.next_edge(), if trigger_open && done.is_none() => {
                    if edge.is_some() {
                        // The key that sent it may have taken focus briefly.
                        target.activated();
                    }
                    match edge {
                        Some(TriggerEdge::Release) => {
                            myna_core::info_log!("ctrl", "release: graceful stop, finalizing");
                            stop.stop();
                            enter_finalizing(state, indicator.as_mut()).await;
                            // Stop reading the trigger for this utterance: any
                            // further edges (the next push-to-talk cycle) belong to
                            // the next session, not this finalizing one.
                            trigger_open = false;
                        }
                        Some(TriggerEdge::Press) => {} // ignore an extra press while recording
                        None => {
                            trigger_open = false;
                            stop.stop();
                            enter_finalizing(state, indicator.as_mut()).await;
                        }
                    }
                }
                // A fresh stats snapshot: the policy's chance to end a toggle
                // session the user walked away from. Ends exactly like a
                // Release, plus the trigger-parity resync a FocusOut needs,
                // because no edge was read off the trigger for this end.
                changed = stats.changed(), if stats_open && done.is_none() => {
                    if changed.is_err() {
                        stats_open = false;
                    } else if auto_stop_due(&stats.borrow(), auto_stop.get()) {
                        myna_core::info_log!("ctrl", "silence timeout: graceful stop, finalizing");
                        stop.stop();
                        enter_finalizing(state, indicator.as_mut()).await;
                        trigger.resync().await;
                        trigger_open = false;
                        stats_open = false;
                    }
                }
                // Before the queue, so the arms above are already shut off by
                // the time the drain below runs: an edge that arrives once the
                // session is over belongs to the next utterance.
                result = &mut run, if done.is_none() => done = Some(result),
                // Queued events, before and after the session finishes: the
                // drain is this same arm, so a focus loss is still seen first.
                ev = events_rx.recv(), if events_open => match ev {
                    Some(ev) => {
                        ending = route_event(
                            ev,
                            target.as_mut(),
                            indicator.as_mut(),
                            state,
                            RouteFlags {
                                ending,
                                preedit: preedit.get() && supports_preedit && held.processor.types(),
                                warned,
                            },
                            &mut utterance,
                            &mut held,
                        )
                        .await;
                    }
                    // The session dropped its sender: nothing more can arrive.
                    None => events_open = false,
                },
            }
        };

        // Cancelled while the controller was busy elsewhere, in a step.
        if cancel.as_ref().is_some_and(|c| c.is_set()) {
            ending = ending.or(Ending::Cancelled);
        }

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
            (Ok(SessionOutcome::Aborted), _) => {
                crate::hold::append(&mut unprocessed, &utterance.buffer.pending);
                history::Outcome::Cancelled
            }
            (_, Ending::Cancelled) => {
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

        // Terminal disposition.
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
            match outcome {
                Ok(SessionOutcome::Completed { transcript }) => {
                    myna_core::info_log!("ctrl", "utterance completed");
                    ensure_finalizing(&mut self.state);
                    let warning = utterance.warning.as_ref();
                    let completion = completion_indicator_state(
                        &transcript,
                        ending.delivery(utterance.buffer.dropped()),
                        quality_of(&stats),
                        warning.map(|w| w.headline.as_str()),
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
                    report_failure(self.indicator.as_mut(), failure.headline, &failure.detail)
                        .await;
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

        advance(&mut self.state, DictationState::Idle);
        // Drain any hotkey pokes that queued while we were in Finalizing (with
        // the trigger paused): otherwise the outer `run()` loop would deliver
        // them one-by-one on next_edge(), each flipping the toggle and driving
        // a ghost Recording→Finalizing cycle per spam poke. No-op for
        // the stdin trigger, where every edge is real.
        self.trigger.discard_pending().await;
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

/// D4: whether to dictate where the backend cannot tell a secure field from
/// any other. Yes, as into an `IBus` field that sends no content type; refusing
/// would refuse every field such a backend sees. The one place to change it.
fn dictates_into(detection: Support) -> bool {
    match detection {
        Support::Supported => true,
        Support::Unknown => true,
    }
}

/// What the user is told about an [`InjectError`]: wording is the caller's,
/// translated through the desktop gettext domain.
trait Headline {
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
async fn report_failure(indicator: &mut dyn Indicator, headline: impl Into<String>, detail: &str) {
    let headline = headline.into();
    myna_core::info_log!("controller", "{headline} ({detail})");
    indicator.set_last_error(&headline, detail).await;
    indicator
        .set_state(IndicatorState::critical(headline))
        .await;
}

/// Enter `Finalizing` from an active state (idempotent — a no-op if already
/// finalizing or past it).
async fn enter_finalizing(state: &mut DictationState, indicator: &mut dyn Indicator) {
    if matches!(
        *state,
        DictationState::Recording | DictationState::Transcribing
    ) {
        advance(state, DictationState::Finalizing);
        indicator.set_state(IndicatorState::Finalizing).await;
    }
}

/// Ensure we are in `Finalizing` before completing (a clip that plays out
/// without an explicit Release still passes through Finalizing).
fn ensure_finalizing(state: &mut DictationState) {
    if matches!(
        *state,
        DictationState::Recording | DictationState::Transcribing
    ) {
        advance(state, DictationState::Finalizing);
    }
}

/// Move to a terminal state (`Completed`/`Cancelled`/`Error`) from wherever the
/// session ended, passing through `Finalizing` if still active.
fn finalize_state(state: &mut DictationState, terminal: DictationState) {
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
async fn route_event(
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
        warned,
    } = flags;
    // A non-Final event is a boundary: flush the buffered final burst as one
    // commit before handling it (so ordering with `done`/indicator holds).
    if !matches!(event, OrchestratorEvent::Final(_)) {
        let ready = if held.on {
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
        if warning.is_none() && !warned.contains(&key) {
            *warning = Some(PendingWarning {
                key,
                headline: notice.headline.clone(),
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
    if let OrchestratorEvent::Unstable(text) = &event {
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
struct Held<'a> {
    on: bool,
    processor: &'a mut dyn Processor,
    draft: &'a mut dyn DraftView,
    /// The recogniser's current guess after the held text.
    tail: String,
    /// Text a lost field never received, for the record.
    lost: String,
}

#[derive(Clone, Copy)]
struct RouteFlags<'a> {
    ending: Ending,
    preedit: bool,
    warned: &'a BTreeSet<String>,
}

/// What one utterance accumulates as its events arrive, and what the terminal
/// disposition is then drawn from. Per utterance by construction: anything
/// carried over from the last one would read as this one's.
#[derive(Default)]
struct Utterance {
    buffer: CommitBuffer,
    drops: AudioDrops,
    warning: Option<PendingWarning>,
    /// How the model served this session: `None` until it is ready, then its
    /// latest warning's headline, if any. Unlike `warning`, never deduplicated.
    serving: Option<Option<String>>,
}

/// A backend warning waiting for a completion to show it.
struct PendingWarning {
    /// Its wire code, or its headline when it came without one.
    key: String,
    headline: String,
}

/// Committed text buffered for coalesced insertion, for one utterance.
///
/// Consecutive `Final`s are joined here and inserted as ONE `CommitText`:
/// rapid successive `IBus` commits race and only the last one lands in the
/// target (the "only the last bit gets inserted" bug).
#[derive(Default)]
struct CommitBuffer {
    /// Committed text not yet inserted.
    pending: String,
    /// Whether this utterance has already inserted text. Streaming commits
    /// flush *separately* (spaced by liveness/unstable events), so a later
    /// flush needs a separator from the text already in the field.
    committed_any: bool,
    /// The last character inserted, for the separator before the next flush.
    last_inserted: Option<char>,
    /// Whether buffered text was discarded or refused (see [`Self::dropped`]).
    dropped: bool,
}

impl CommitBuffer {
    /// Append stable committed text to the buffer.
    ///
    /// Whitespace-aware join: servers whose segments carry natural
    /// (leading-space) whitespace concatenate verbatim (contract I2);
    /// stripped-segment servers get a separator - never a double space.
    fn push(&mut self, text: &str) {
        crate::hold::append(&mut self.pending, text);
    }

    /// Whether text this utterance produced reached no field: the ending
    /// disallowed the write, or the target refused it because its lease is
    /// gone. Other backend failures stay best-effort and are not counted here
    /// - a real delivery disposition for them is its own change.
    fn dropped(&self) -> bool {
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
    async fn flush(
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
        let mut text = if held.on {
            let rest = self.pending.split_off(ready);
            let heard = std::mem::replace(&mut self.pending, rest.trim_start().to_owned());
            if heard.trim().is_empty() {
                return Ending::None;
            }
            held.processor.process(heard.trim().to_owned()).await
        } else {
            let text = std::mem::take(&mut self.pending);
            held.processor.passed(&text);
            text
        };
        if !held.processor.types() || (held.on && text.trim().is_empty()) {
            return Ending::None;
        }
        let separate = if self.committed_any {
            self.last_inserted
                .is_some_and(|before| crate::hold::continues_after(before, &text))
        } else {
            target
                .char_before_cursor()
                .is_some_and(|before| crate::hold::continues_after(before, &text))
        };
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

    fn record(&mut self, result: Result<(), InjectError>) -> Ending {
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

/// Every buffered byte, typed as heard: the streaming flush tests drive.
#[cfg(test)]
impl CommitBuffer {
    async fn flush_all(&mut self, target: &mut dyn Target, allowed: bool) -> Ending {
        let mut held = Held {
            on: false,
            processor: &mut Unprocessed,
            draft: &mut NoDraftView,
            tail: String::new(),
            lost: String::new(),
        };
        let all = self.pending.len();
        self.flush(target, allowed, all, &mut held).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── T005: state-machine legality ─────────────────────────────────────────

    const ALL: [DictationState; 8] = [
        DictationState::Idle,
        DictationState::Starting,
        DictationState::Recording,
        DictationState::Transcribing,
        DictationState::Finalizing,
        DictationState::Completed,
        DictationState::Cancelled,
        DictationState::Error,
    ];

    /// The exact legal edge set from data-model.md.
    fn legal_edges() -> Vec<(DictationState, DictationState)> {
        use DictationState::*;
        vec![
            (Idle, Starting),
            (Starting, Recording),
            (Starting, Cancelled),
            (Starting, Error),
            (Starting, Idle),
            (Recording, Transcribing),
            (Recording, Finalizing),
            (Recording, Cancelled),
            (Recording, Error),
            (Transcribing, Recording),
            (Transcribing, Finalizing),
            (Transcribing, Cancelled),
            (Transcribing, Error),
            (Finalizing, Completed),
            (Finalizing, Cancelled),
            (Finalizing, Error),
            (Completed, Idle),
            (Cancelled, Idle),
            (Error, Idle),
        ]
    }

    #[test]
    fn every_legal_transition_is_accepted() {
        let builder = DesktopController::builder();
        assert!(format!("{builder:?}").contains("DesktopControllerBuilder"));
        for (from, to) in legal_edges() {
            assert!(from.can_transition(to), "expected {from:?} → {to:?} legal");
        }
    }

    #[test]
    fn every_other_transition_is_rejected() {
        let legal = legal_edges();
        for &from in &ALL {
            for &to in &ALL {
                if !legal.contains(&(from, to)) {
                    assert!(
                        !from.can_transition(to),
                        "expected {from:?} → {to:?} to be illegal"
                    );
                }
            }
        }
    }

    // ── T009: OrchestratorEvent → IndicatorState mapping ──────────────────────

    #[test]
    fn transcribing_maps_to_recording_during_capture() {
        assert_eq!(
            event_to_indicator(&OrchestratorEvent::Transcribing, DictationState::Recording),
            Some(IndicatorState::Recording)
        );
        assert_eq!(
            event_to_indicator(
                &OrchestratorEvent::Transcribing,
                DictationState::Transcribing,
            ),
            Some(IndicatorState::Recording),
            "still listening once state has itself advanced to Transcribing"
        );
    }

    #[test]
    fn stale_liveness_events_after_finalizing_do_not_clobber_the_indicator() {
        for event in [
            OrchestratorEvent::Loading,
            OrchestratorEvent::Ready,
            OrchestratorEvent::Transcribing,
        ] {
            assert_eq!(
                event_to_indicator(&event, DictationState::Finalizing),
                None,
                "{event:?} arriving once Finalizing must not touch the indicator"
            );
        }
    }

    #[test]
    fn a_pending_warning_outranks_noise_but_not_an_empty_transcript() {
        let gpu = Some("Using the CPU: GPU unavailable");
        assert_eq!(
            completion_indicator_state("hello", Delivery::Landed, InputQuality::Noisy, gpu),
            IndicatorState::recoverable("Using the CPU: GPU unavailable")
        );
        assert_eq!(
            completion_indicator_state("", Delivery::Landed, InputQuality::Ok, gpu),
            IndicatorState::recoverable("No speech detected")
        );
        assert_eq!(
            completion_indicator_state("hello", Delivery::Dropped, InputQuality::Ok, gpu),
            IndicatorState::recoverable("Focus lost")
        );
    }

    #[test]
    fn completion_over_a_noisy_input_maps_to_the_noise_notice() {
        assert_eq!(
            completion_indicator_state("all done", Delivery::Landed, InputQuality::Noisy, None),
            IndicatorState::recoverable("Background noise is high")
        );
        assert_eq!(
            completion_indicator_state("", Delivery::Landed, InputQuality::Noisy, None),
            IndicatorState::recoverable("No speech detected")
        );
        assert_eq!(
            completion_indicator_state("", Delivery::FocusLost, InputQuality::Noisy, None),
            IndicatorState::recoverable("Focus lost")
        );
    }

    // ── Input quality ─────────────────────────────────────────────────────────

    fn stats(snr_db: Option<f32>) -> AudioStats {
        AudioStats {
            snr_db,
            ..Default::default()
        }
    }

    #[test]
    fn noise_close_under_the_speech_is_noisy() {
        assert_eq!(input_quality(&stats(Some(4.0))), InputQuality::Noisy);
        assert_eq!(
            input_quality(&stats(Some(MIN_SNR_DB - 0.01))),
            InputQuality::Noisy
        );
        assert_eq!(input_quality(&stats(Some(MIN_SNR_DB))), InputQuality::Ok);
        assert_eq!(input_quality(&stats(Some(37.0))), InputQuality::Ok);
    }

    // ── Auto-stop ─────────────────────────────────────────────────────────────

    fn progress(captured_ms: u64, last_voice_ms: Option<u64>) -> AudioStats {
        AudioStats {
            captured: Duration::from_millis(captured_ms),
            last_voice: last_voice_ms.map(Duration::from_millis),
            ..Default::default()
        }
    }

    #[test]
    fn silence_counts_from_the_start_when_nothing_was_said() {
        let policy = AutoStop::toggle(Duration::from_secs(30));
        assert!(!auto_stop_due(&progress(29_900, None), policy));
        assert!(auto_stop_due(&progress(30_000, None), policy));
    }

    #[test]
    fn silence_counts_from_the_last_voice() {
        let policy = AutoStop::toggle(Duration::from_secs(30));
        assert!(!auto_stop_due(&progress(40_000, Some(20_000)), policy));
        assert!(auto_stop_due(&progress(50_000, Some(20_000)), policy));
    }

    #[test]
    fn a_zero_silence_setting_never_stops_however_long_the_session() {
        let policy = AutoStop::toggle(Duration::ZERO);
        assert!(!auto_stop_due(&progress(3_600_000, None), policy));
    }

    #[test]
    fn done_waits_for_target_release_before_touching_the_indicator() {
        assert_eq!(
            event_to_indicator(
                &OrchestratorEvent::Done("all done".into()),
                DictationState::Finalizing,
            ),
            None
        );
    }

    #[test]
    fn completion_indicator_state_splits_on_empty_transcript() {
        assert_eq!(
            completion_indicator_state("", Delivery::Landed, InputQuality::Ok, None),
            IndicatorState::recoverable("No speech detected")
        );
        assert_eq!(
            completion_indicator_state("   ", Delivery::Landed, InputQuality::Ok, None),
            IndicatorState::recoverable("No speech detected")
        );
        assert_eq!(
            completion_indicator_state("hello", Delivery::Landed, InputQuality::Ok, None),
            IndicatorState::Hidden
        );
    }

    /// Regression (manual test report, 2026-07-31): `focus_lost` overrides
    /// the empty-transcript message.
    #[test]
    fn completion_indicator_state_focus_lost_overrides_empty_transcript_message() {
        assert_eq!(
            completion_indicator_state("", Delivery::FocusLost, InputQuality::Ok, None),
            IndicatorState::recoverable("Focus lost")
        );
        assert_eq!(
            completion_indicator_state("   ", Delivery::FocusLost, InputQuality::Ok, None),
            IndicatorState::recoverable("Focus lost"),
            "whitespace-only transcript still counts as empty"
        );
        assert_eq!(
            completion_indicator_state("hello", Delivery::FocusLost, InputQuality::Ok, None),
            IndicatorState::Hidden,
            "captured text hides the indicator even if focus was later lost"
        );
    }

    #[test]
    fn error_maps_to_error_with_its_headline() {
        assert_eq!(
            event_to_indicator(
                &OrchestratorEvent::Error {
                    code: "x".into(),
                    failure: myna_orchestrator::Failure::new("Model error", "boom"),
                },
                DictationState::Recording,
            ),
            Some(IndicatorState::critical("Model error"))
        );
    }

    #[test]
    fn every_inject_error_has_its_headline() {
        let cases = [
            (InjectError::SecureField, "Password field skipped"),
            (InjectError::NoTarget, "No text field focused"),
            (InjectError::FocusLost, "Focus lost"),
            (InjectError::Unavailable("x".into()), "Typing unavailable"),
            (InjectError::Backend("x".into()), "Typing failed"),
        ];
        for (error, headline) in cases {
            assert_eq!(error.headline(), headline);
            assert_ne!(error.to_string(), headline, "the detail says more");
        }
    }

    // ── Ending: the one reason an utterance stopped writing ───────────────────

    #[test]
    fn the_gravest_ending_wins_however_the_loss_was_noticed() {
        assert_eq!(Ending::None.or(Ending::FocusLost), Ending::FocusLost);
        assert_eq!(Ending::FocusLost.or(Ending::None), Ending::FocusLost);
        assert_eq!(Ending::FocusLost.or(Ending::TargetGone), Ending::TargetGone);
        assert_eq!(Ending::TargetGone.or(Ending::FocusLost), Ending::TargetGone);
    }

    #[test]
    fn only_an_unended_utterance_may_write() {
        assert!(Ending::None.writes_allowed());
        assert!(!Ending::FocusLost.writes_allowed());
        assert!(!Ending::TargetGone.writes_allowed());
    }

    #[test]
    fn dropped_text_outranks_the_reason_the_utterance_ended() {
        assert_eq!(Ending::None.delivery(false), Delivery::Landed);
        assert_eq!(Ending::FocusLost.delivery(false), Delivery::FocusLost);
        // A closed target has its own "dictation target closed" message.
        assert_eq!(Ending::TargetGone.delivery(false), Delivery::Landed);
        for ending in [Ending::None, Ending::FocusLost, Ending::TargetGone] {
            assert_eq!(
                ending.delivery(true),
                Delivery::Dropped,
                "text that reached no field is the whole story: {ending:?}"
            );
        }
    }

    /// Text the target refused landed nowhere, so the completion must say so
    /// however much was transcribed: a hidden indicator reports an insertion
    /// that never happened.
    #[test]
    fn dropped_text_is_reported_however_much_was_transcribed() {
        assert_eq!(
            completion_indicator_state("hello", Delivery::Dropped, InputQuality::Ok, None),
            IndicatorState::recoverable("Focus lost")
        );
        assert_eq!(
            completion_indicator_state("hello", Delivery::Dropped, InputQuality::Noisy, None),
            IndicatorState::recoverable("Focus lost"),
            "what never landed outranks the noise notice"
        );
    }

    // ── CommitBuffer: what a target's refusal means ───────────────────────────

    /// A [`Target`] that answers the next commit with a scripted error and
    /// records what it was asked to insert.
    #[derive(Debug, Default)]
    struct ScriptedTarget {
        answer: Option<InjectError>,
        commits: Vec<String>,
        before_cursor: Option<char>,
    }

    impl ScriptedTarget {
        fn refusing(err: InjectError) -> Self {
            Self {
                answer: Some(err),
                ..Self::default()
            }
        }

        fn after(before: char) -> Self {
            Self {
                before_cursor: Some(before),
                ..Self::default()
            }
        }
    }

    #[async_trait]
    impl Target for ScriptedTarget {
        async fn commit(&mut self, text: &str) -> Result<(), InjectError> {
            self.commits.push(text.to_string());
            match self.answer.take() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        fn char_before_cursor(&self) -> Option<char> {
            self.before_cursor
        }

        fn focus_events(&self) -> BoxStream<'static, FocusEvent> {
            futures_util::stream::empty().boxed()
        }

        async fn release(self: Box<Self>) -> Result<(), InjectError> {
            Ok(())
        }
    }

    async fn first_flush(target: &mut ScriptedTarget, text: &str) -> String {
        let mut buffer = CommitBuffer::default();
        buffer.push(text);
        assert_eq!(buffer.flush_all(target, true).await, Ending::None);
        target.commits.pop().expect("one commit")
    }

    #[tokio::test]
    async fn a_dictation_is_spaced_from_the_text_before_the_cursor() {
        let mut target = ScriptedTarget::after('.');
        assert_eq!(first_flush(&mut target, "Many").await, " Many");
        let mut target = ScriptedTarget::after('d');
        assert_eq!(
            first_flush(&mut target, " and").await,
            " and",
            "never a double space"
        );
        let mut target = ScriptedTarget::after(' ');
        let mut buffer = CommitBuffer::default();
        buffer.push("one");
        buffer.flush_all(&mut target, true).await;
        buffer.push("two");
        buffer.flush_all(&mut target, true).await;
        assert_eq!(
            target.commits,
            vec!["one", " two"],
            "later flushes follow this dictation's own text"
        );
    }

    #[tokio::test]
    async fn a_dictation_is_not_spaced_where_no_space_belongs() {
        let unspaced = [
            (' ', "Many"),
            ('\n', "Many"),
            ('(', "Many"),
            ('\u{201C}', "Many"),
            ('d', "."),
            ('d', ", and"),
            ('d', "?"),
            ('。', "然后"),
            ('d', "然后"),
            ('好', "OK"),
        ];
        for (before, text) in unspaced {
            let mut target = ScriptedTarget::after(before);
            assert_eq!(
                first_flush(&mut target, text).await,
                text,
                "after {before:?}"
            );
        }
        let mut unknown = ScriptedTarget::default();
        assert_eq!(
            first_flush(&mut unknown, "Many").await,
            "Many",
            "a field that does not say gets no space"
        );
    }

    #[tokio::test]
    async fn a_commit_refused_for_focus_loss_ends_the_utterance() {
        let mut target = ScriptedTarget::refusing(InjectError::FocusLost);
        let mut buffer = CommitBuffer::default();
        buffer.push("hello");
        assert_eq!(buffer.flush_all(&mut target, true).await, Ending::FocusLost);
        assert_eq!(target.commits, vec!["hello"]);
        assert!(buffer.dropped(), "the refused text reached no field");
        // The refused text is gone, not queued for a second attempt.
        assert_eq!(buffer.flush_all(&mut target, true).await, Ending::None);
        assert_eq!(target.commits, vec!["hello"]);
    }

    #[tokio::test]
    async fn other_commit_failures_stay_best_effort() {
        // A real delivery disposition for a backend that cannot insert is its
        // own change; until then these are logged and the utterance goes on.
        for err in [
            InjectError::Backend("boom".into()),
            InjectError::Unavailable("ibus down".into()),
            InjectError::SecureField,
        ] {
            let mut target = ScriptedTarget::refusing(err);
            let mut buffer = CommitBuffer::default();
            buffer.push("hello");
            assert_eq!(buffer.flush_all(&mut target, true).await, Ending::None);
            assert_eq!(target.commits, vec!["hello"]);
            assert!(
                !buffer.dropped(),
                "a backend failure says nothing about the target being ours"
            );
        }
    }

    #[tokio::test]
    async fn a_disallowed_flush_discards_without_asking_the_target() {
        let mut target = ScriptedTarget::default();
        let mut buffer = CommitBuffer::default();
        buffer.push("hello");
        assert_eq!(buffer.flush_all(&mut target, false).await, Ending::None);
        assert!(target.commits.is_empty(), "nothing may be inserted");
        assert!(buffer.dropped(), "and the discarded text is reported lost");
        assert_eq!(
            buffer.flush_all(&mut target, true).await,
            Ending::None,
            "the discarded text is not insertable later"
        );
        assert_eq!(target.commits, <[String; 0]>::default());
    }
}
