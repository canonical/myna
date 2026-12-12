//! The orchestrator FSM (plan T40) — the centerpiece of Workstream G.
//!
//! This is the **pure, synchronous** core of the two-region async state machine.
//! It owns no sockets, channels, or
//! timers: it is a function of `(state, input) -> (state', actions)`, which is
//! exactly what makes async edge cases exhaustively and
//! deterministically testable. The async wiring — reading backend events,
//! pushing audio, driving a real session — lives one layer up in
//! [`crate::driver`], which does nothing but pump inputs through `on_input` and
//! execute the [`Action`]s it returns.
//!
//! ## Two orthogonal regions
//!
//! - **Session** ([`SessionState`]): `Active → Finalizing → Done` (or `Failed` /
//!   `Aborted`), per connection. `Finalizing` is the commit-drain window: the
//!   hotkey is released and no more audio is accepted, but the session is *not*
//!   over until the backend emits its terminal event (§3C).
//! - **Residency** ([`Residency`]): `Unloaded → Loading → Resident`, driven
//!   independently by the backend's liveness (`STATUS` / `transcription.progress`
//!   phase). The model may still be loading when the session is already
//!   negotiated. Residency is monotonic within an utterance: a `preparing`
//!   after `Resident` changes nothing, so audio already flowing keeps flowing.
//!
//! ## Accept-gate
//!
//! Audio is accepted **iff** `session == Active` **and** `residency ==
//! Resident` ([`Fsm::accepts_audio`]). The driver does not read audio while the
//! gate is closed, so audio waits in capture rather than being dropped.

use crate::failure::{self, Failure};

/// Fewest characters a draft needs for its language to be announced.
const DRAFT_LANGUAGE_MIN_CHARS: usize = 8;

use myna_core::{
    ErrorData, PcmChunk, Progress, TranscriptionEvent, PHASE_PREPARING, PHASE_READY,
    PHASE_TRANSCRIBING,
};

/// The per-connection session track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// Negotiated; accepting audio (subject to the accept-gate).
    Active,
    /// End-of-audio signalled (`session.finish`); draining the tail, waiting for
    /// the terminal event. **Not** terminal — see §3C commit-drain.
    Finalizing,
    /// Terminal: the backend emitted `transcription.done`.
    Done,
    /// Terminal: a terminal error, or the connection dropped mid-session.
    Failed,
    /// Terminal: the client abandoned the session (`abort`); nothing committed.
    Aborted,
}

impl SessionState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            SessionState::Done | SessionState::Failed | SessionState::Aborted
        )
    }
}

/// The orthogonal model-residency track. Only `Resident` opens the accept-gate,
/// and nothing leaves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Residency {
    /// No load triggered yet (pre-liveness).
    Unloaded,
    /// Model loading (`STATUS{loading}` / `progress.phase = preparing`).
    Loading,
    /// Model resident (`STATUS{ready}` or any transcription activity).
    Resident,
}

impl Residency {
    /// The residency half of the accept-gate.
    pub fn gate_open(self) -> bool {
        matches!(self, Residency::Resident)
    }
}

/// A snapshot of both regions, for assertions and UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsmState {
    pub session: SessionState,
    pub residency: Residency,
}

/// What the FSM surfaces *outward* (to the text injector, the UI, and tests).
/// The residency variants map onto the IE115 `STATUS` liveness `state`.
#[derive(Clone, Debug, PartialEq)]
pub enum OrchestratorEvent {
    /// Model loading — show "warming up"; do not expect transcription.
    Loading,
    /// Model resident, accept-gate open — safe to speak.
    Ready,
    /// Liveness: audio is being transcribed.
    Transcribing,
    /// Unstable UI snippet — no accuracy or retraction guarantee; never commit.
    Snippet(String),
    /// Committed segment text; never retracted.
    Final(String),
    /// Timed word or segment spans accompanying a committed `Final` or `Done`
    /// when the session requested `timestamp_granularity`.
    Segments(Vec<myna_core::Segment>),
    /// Unstable hypothesis text — provisional, may be superseded. NEVER
    /// injected (FR-007); display-only, and only when the user opts in
    /// (e.g. myna-testbed --show-unstable). Injectors ignore this variant.
    Unstable(String),
    /// Utterance complete — the full transcript. Terminal.
    Done(String),
    /// The language the speech model heard changed: the text after this is
    /// in it. A bare code, as the backend reports it.
    Language(String),
    /// A backend error surfaced. Terminal — the session is over. (Every
    /// `transcription.error` is terminal on the wire today; if T31 defines
    /// recoverable/advisory errors, the disposition must ride the wire — e.g.
    /// an `error.recoverable` field — and the §3B retry branch returns here.
    /// Do not reintroduce it as client-side string-matching on codes.)
    Error { code: String, failure: Failure },
    /// A chunk was dropped by the accept-gate, because the session was not
    /// accepting audio: after end-of-audio, or on a terminal session. There is
    /// no second reason - audio before readiness waits in capture instead.
    AudioDropped,
    /// Capture faulted with audio already accepted. Not terminal: the utterance
    /// is being finished with the audio captured before the fault, and the
    /// failure lands with the terminal [`OrchestratorEvent::Error`] once that
    /// transcript is in. A UI shows the finishing phase from here, never a
    /// completion.
    CaptureLost { fault: Failure },
    /// The backend serves, but worse than it should: a GPU engine on the CPU,
    /// a model thrashing for memory. Not terminal. `code` is the wire's name
    /// for the condition, when it gave one.
    Warning {
        code: Option<String>,
        notice: Failure,
    },
}

/// A side effect the driver must perform after a transition. Keeping effects as
/// data (rather than calling out directly) is what keeps [`Fsm`] pure.
#[derive(Debug)]
pub enum Action {
    /// Push this chunk to the backend (gate was open).
    ForwardAudio(PcmChunk),
    /// Send `session.finish` upstream.
    SendFinish,
    /// Abort the backend session (close without finishing).
    SendAbort,
    /// Surface an event to the caller.
    Emit(OrchestratorEvent),
}

/// An input the FSM reacts to: from the client side (audio / hotkey) or from the
/// backend (transcript events / connection loss).
#[derive(Debug)]
pub enum Input {
    /// A PCM chunk from the audio adapter.
    Audio(PcmChunk),
    /// Hotkey released — end of the current utterance.
    EndOfAudio,
    /// The client abandoned the utterance.
    Abort,
    /// Local audio capture faulted (e.g. the mic/device went away). Unlike
    /// [`Input::Abort`] this is not a deliberate user cancel — it carries a
    /// diagnostic and surfaces as a `Failed` outcome so the fault is visible,
    /// while still closing the backend session with nothing committed.
    CaptureFailed { fault: Failure },
    /// Local audio capture faulted with audio already accepted, which is queued
    /// ahead of this. Not terminal, and not a gate change: the accepted audio
    /// keeps flowing and the end-of-audio behind it still finishes the
    /// utterance, so the user gets the words they had already said. The fault
    /// is held until the terminal, where it becomes the session's failure.
    CaptureLost { fault: Failure },
    /// A transcript event arrived from the backend.
    Backend(TranscriptionEvent),
    /// The backend connection closed (optionally with a wire-error reason).
    BackendClosed { error: Option<String> },
    /// The backend made no progress within the driver's deadline.
    Stalled,
}

/// How a completed [`Fsm`] run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionOutcome {
    /// `transcription.done` — the full committed transcript.
    Completed { transcript: String },
    /// Terminal error or unexpected disconnect.
    Failed { code: String, failure: Failure },
    /// The client aborted; nothing committed.
    Aborted,
}

/// The two-region FSM. Construct with [`Fsm::new`], feed [`Input`]s to
/// [`Fsm::on_input`], and read the resulting [`Action`]s.
#[derive(Debug)]
pub struct Fsm {
    session: SessionState,
    residency: Residency,
    transcript: String,
    /// The language last reported, so only a change reaches the client.
    language: Option<String>,
    failure: Option<(String, Failure)>,
    /// A capture fault the utterance is being salvaged from (see
    /// [`Input::CaptureLost`]): held here until the terminal, where it fails
    /// the session on its own or is folded into whatever failed first, so the
    /// device is never the failure nobody hears about.
    capture_fault: Option<Failure>,
    /// True once a committed `Final` has emitted timed segments, so `Done`
    /// does not emit the same segments a second time.
    emitted_segments: bool,
}

impl Default for Fsm {
    fn default() -> Self {
        Self::new()
    }
}

impl Fsm {
    pub fn new() -> Self {
        Self {
            // The session is negotiated by the time the FSM runs (the handshake
            // is the backend's `open_session`), so it starts Active. The model
            // may still be cold — residency starts Unloaded and is driven by
            // liveness.
            session: SessionState::Active,
            residency: Residency::Unloaded,
            transcript: String::new(),
            language: None,
            failure: None,
            capture_fault: None,
            emitted_segments: false,
        }
    }

    pub fn state(&self) -> FsmState {
        FsmState {
            session: self.session,
            residency: self.residency,
        }
    }

    /// The accept-gate: whether audio may be forwarded now.
    pub fn accepts_audio(&self) -> bool {
        self.session == SessionState::Active && self.residency.gate_open()
    }

    /// The outcome, once [`SessionState::is_terminal`] holds.
    pub fn outcome(&self) -> Option<SessionOutcome> {
        match self.session {
            SessionState::Done => Some(SessionOutcome::Completed {
                transcript: self.transcript.clone(),
            }),
            SessionState::Failed => {
                let (code, failure) = self.failure.clone().unwrap_or_else(|| {
                    (
                        "internal".into(),
                        Failure::new(failure::transcription_failed(), String::new()),
                    )
                });
                Some(SessionOutcome::Failed { code, failure })
            }
            SessionState::Aborted => Some(SessionOutcome::Aborted),
            SessionState::Active | SessionState::Finalizing => None,
        }
    }

    /// The single transition function. Returns the effects the driver applies.
    pub fn on_input(&mut self, input: Input) -> Vec<Action> {
        let mut actions = Vec::new();
        match input {
            Input::Audio(chunk) => self.on_audio(chunk, &mut actions),
            Input::EndOfAudio => self.on_end_of_audio(&mut actions),
            Input::Abort => self.on_abort(&mut actions),
            Input::CaptureFailed { fault } => self.on_capture_failed(fault, &mut actions),
            Input::CaptureLost { fault } => self.on_capture_lost(fault, &mut actions),
            Input::Backend(event) => self.on_backend(event, &mut actions),
            Input::BackendClosed { error } => self.on_backend_closed(error, &mut actions),
            Input::Stalled => self.on_stalled(&mut actions),
        }
        actions
    }

    fn on_audio(&mut self, chunk: PcmChunk, out: &mut Vec<Action>) {
        if self.accepts_audio() {
            out.push(Action::ForwardAudio(chunk));
        } else {
            out.push(Action::Emit(OrchestratorEvent::AudioDropped));
        }
    }

    fn on_end_of_audio(&mut self, out: &mut Vec<Action>) {
        // Only meaningful from Active; idempotent otherwise (double release,
        // release after a terminal event).
        if self.session == SessionState::Active {
            self.session = SessionState::Finalizing;
            out.push(Action::SendFinish);
        }
    }

    fn on_abort(&mut self, out: &mut Vec<Action>) {
        if !self.session.is_terminal() {
            self.session = SessionState::Aborted;
            out.push(Action::SendAbort);
        }
    }

    fn on_capture_failed(&mut self, fault: Failure, out: &mut Vec<Action>) {
        // A capture fault is terminal like an abort (close the backend session,
        // commit nothing) but must be visible: land in `Failed` with a stable
        // client-local code, not silently in `Aborted`.
        if !self.session.is_terminal() {
            self.session = SessionState::Failed;
            self.failure = Some(("capture_failed".into(), fault));
            out.push(Action::SendAbort);
        }
    }

    fn on_capture_lost(&mut self, fault: Failure, out: &mut Vec<Action>) {
        // Not a terminal, and not a gate change: the audio accepted before the
        // fault is queued behind this and still has to be sent, finished and
        // transcribed. Only the first fault is kept - the one that ended
        // capture explains it.
        if self.session.is_terminal() || self.capture_fault.is_some() {
            return;
        }
        self.capture_fault = Some(fault.clone());
        out.push(Action::Emit(OrchestratorEvent::CaptureLost { fault }));
    }

    fn on_backend(&mut self, event: TranscriptionEvent, out: &mut Vec<Action>) {
        // Late events after a terminal state are ignored (e.g. a stray frame
        // racing a close).
        if self.session.is_terminal() {
            return;
        }
        match event {
            TranscriptionEvent::Progress(p) => self.on_progress(p, out),
            TranscriptionEvent::Final(f) => {
                self.mark_resident(out);
                // T032/T033 (feature 007): route on disposition. Committed text
                // is inject-safe (Final); unstable hypothesis text is display-
                // only (Unstable) and must never reach an injector (FR-007).
                match f.disposition {
                    myna_core::Disposition::Committed => {
                        self.on_language(f.language, out);
                        if !f.segments.is_empty() {
                            self.emitted_segments = true;
                            out.push(Action::Emit(OrchestratorEvent::Segments(f.segments)));
                        }
                        out.push(Action::Emit(OrchestratorEvent::Final(f.text)))
                    }
                    myna_core::Disposition::Unstable => {
                        // A word or two is too little to tell a language by.
                        if f.text.trim().chars().count() >= DRAFT_LANGUAGE_MIN_CHARS {
                            self.on_language(f.language, out);
                        }
                        out.push(Action::Emit(OrchestratorEvent::Unstable(f.text)))
                    }
                }
            }
            TranscriptionEvent::Done(d) => {
                self.on_language(d.language, out);
                self.transcript = d.text.clone();
                if !d.segments.is_empty() && !self.emitted_segments {
                    out.push(Action::Emit(OrchestratorEvent::Segments(d.segments)));
                }
                out.push(Action::Emit(OrchestratorEvent::Done(d.text)));
                // The transcript the salvage was for is out; now the device
                // failure it was salvaged from, which the user has not been
                // told about yet.
                match self.capture_fault.take() {
                    Some(fault) => self.terminate("capture_failed", fault, out),
                    None => self.session = SessionState::Done,
                }
            }
            TranscriptionEvent::Error(e) => self.on_error(e, out),
        }
    }

    /// Tell the client the language of the text that follows, when the
    /// backend reports one that differs from the last.
    fn on_language(&mut self, heard: Option<String>, out: &mut Vec<Action>) {
        if let Some(heard) = heard.filter(|l| self.language.as_ref() != Some(l)) {
            self.language = Some(heard.clone());
            out.push(Action::Emit(OrchestratorEvent::Language(heard)));
        }
    }

    fn on_progress(&mut self, p: Progress, out: &mut Vec<Action>) {
        match p.phase.as_str() {
            // Once resident, a backend that reloads must still take the audio
            // it is sent, or fail explicitly: the gate never closes again.
            PHASE_PREPARING => {
                if self.residency == Residency::Unloaded {
                    self.residency = Residency::Loading;
                    out.push(Action::Emit(OrchestratorEvent::Loading));
                }
            }
            PHASE_READY => self.mark_resident(out),
            PHASE_TRANSCRIBING => {
                self.mark_resident(out);
                out.push(Action::Emit(OrchestratorEvent::Transcribing));
            }
            // Unknown phase: ignore (forward-compatible — additive phases are a
            // liveness detail, not a contract break).
            _ => {}
        }
        if let Some(snippet) = p.snippet {
            out.push(Action::Emit(OrchestratorEvent::Snippet(snippet)));
        }
        if let Some(text) = p.warning {
            let headline = failure::warning_headline(p.warning_code.as_deref(), &text);
            out.push(Action::Emit(OrchestratorEvent::Warning {
                code: p.warning_code,
                notice: Failure::new(headline, text),
            }));
        }
    }

    /// Open the accept-gate the first time we see the model is resident, emitting
    /// `Ready` exactly once per transition into residency.
    fn mark_resident(&mut self, out: &mut Vec<Action>) {
        if self.residency != Residency::Resident {
            self.residency = Residency::Resident;
            out.push(Action::Emit(OrchestratorEvent::Ready));
        }
    }

    fn on_error(&mut self, e: ErrorData, out: &mut Vec<Action>) {
        // §3B: every backend error fails the session — that is the wire's
        // actual contract (both dialects treat `transcription.error`/`error`
        // as utterance-terminal). See the `OrchestratorEvent::Error` note for
        // where a T31 recoverable disposition would slot back in.
        let failure = if e.code == myna_core::ERROR_OUT_OF_MEMORY {
            failure::out_of_memory(e.message)
        } else if e.code == myna_core::ERROR_MODEL_NOT_INSTALLED {
            failure::model_missing(e.message)
        } else {
            Failure::new(failure::transcription_failed(), e.message)
        };
        self.fail(&e.code, failure, out);
    }

    fn on_stalled(&mut self, out: &mut Vec<Action>) {
        if self.session.is_terminal() {
            return;
        }
        out.push(Action::SendAbort);
        self.fail(
            "backend_unresponsive",
            Failure::new(
                failure::model_not_responding(),
                "the transcription service stopped responding",
            ),
            out,
        );
    }

    fn on_backend_closed(&mut self, error: Option<String>, out: &mut Vec<Action>) {
        if self.session.is_terminal() {
            // Expected: the backend closes right after its terminal event.
            return;
        }
        let detail = error
            .unwrap_or_else(|| "backend connection closed before the session completed".into());
        self.fail(
            "connection_closed",
            Failure::new(failure::model_connection_lost(), detail),
            out,
        );
    }

    /// Fail the session, keeping a capture fault the utterance was being
    /// salvaged from: whatever went wrong while finishing is the failure, but
    /// the device that started it is not dropped from the story. The headline
    /// is the primary failure's; the fault survives in the detail.
    fn fail(&mut self, code: &str, failure: Failure, out: &mut Vec<Action>) {
        let failure = match self.capture_fault.take() {
            Some(fault) => Failure {
                detail: format!("{} ({})", failure.detail, fault.detail),
                ..failure
            },
            None => failure,
        };
        self.terminate(code, failure, out);
    }

    /// Surface a failure and end the session with it. The one place a `Failed`
    /// outcome is built from an error the user is shown.
    fn terminate(&mut self, code: &str, failure: Failure, out: &mut Vec<Action>) {
        out.push(Action::Emit(OrchestratorEvent::Error {
            code: code.to_string(),
            failure: failure.clone(),
        }));
        self.failure = Some((code.to_string(), failure));
        self.session = SessionState::Failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::{AudioFormat, TranscriptionFinal};

    fn chunk() -> PcmChunk {
        let fmt = AudioFormat::default();
        PcmChunk::new(vec![0u8; 3200], fmt) // ~100 ms
    }

    fn progress(phase: &str) -> TranscriptionEvent {
        TranscriptionEvent::Progress(Progress::phase(phase))
    }

    fn snippet(text: &str) -> TranscriptionEvent {
        TranscriptionEvent::Progress(Progress::snippet(PHASE_TRANSCRIBING, text))
    }

    fn final_seg(text: &str) -> TranscriptionEvent {
        TranscriptionEvent::Final(TranscriptionFinal {
            text: text.into(),
            segments: vec![],
            ..Default::default()
        })
    }

    fn done(text: &str) -> TranscriptionEvent {
        TranscriptionEvent::Done(TranscriptionFinal {
            text: text.into(),
            segments: vec![],
            ..Default::default()
        })
    }

    /// T028: a committed streaming delta (disposition=committed, with index).
    fn committed_seg(text: &str, segment_index: u32) -> TranscriptionEvent {
        TranscriptionEvent::Final(TranscriptionFinal {
            text: text.into(),
            segments: vec![],
            disposition: myna_core::Disposition::Committed,
            segment_index: Some(segment_index),
            language: None,
        })
    }

    /// T033: an unstable hypothesis delta (disposition=unstable).
    fn unstable_seg(text: &str) -> TranscriptionEvent {
        TranscriptionEvent::Final(TranscriptionFinal {
            text: text.into(),
            segments: vec![],
            disposition: myna_core::Disposition::Unstable,
            segment_index: None,
            language: None,
        })
    }

    fn error(code: &str) -> TranscriptionEvent {
        TranscriptionEvent::Error(ErrorData {
            code: code.into(),
            message: "boom".into(),
        })
    }

    /// Collect the `OrchestratorEvent`s from a batch of actions, ignoring the
    /// transport actions.
    fn emitted(actions: &[Action]) -> Vec<OrchestratorEvent> {
        actions
            .iter()
            .filter_map(|a| {
                if let Action::Emit(e) = a {
                    Some(e.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    fn is_forward(action: &Action) -> bool {
        matches!(action, Action::ForwardAudio(_))
    }

    #[test]
    fn starts_active_and_unloaded() {
        let fsm = Fsm::new();
        assert_eq!(
            fsm.state(),
            FsmState {
                session: SessionState::Active,
                residency: Residency::Unloaded
            }
        );
        assert_eq!(fsm.outcome(), None);
    }

    #[test]
    fn liveness_drives_residency_region() {
        let mut fsm = Fsm::new();
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(progress(PHASE_PREPARING)))),
            vec![OrchestratorEvent::Loading]
        );
        assert_eq!(fsm.state().residency, Residency::Loading);

        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(progress(PHASE_READY)))),
            vec![OrchestratorEvent::Ready]
        );
        assert_eq!(fsm.state().residency, Residency::Resident);

        // Ready is emitted exactly once — a redundant ready is a no-op.
        assert!(emitted(&fsm.on_input(Input::Backend(progress(PHASE_READY)))).is_empty());
    }

    #[test]
    fn a_progress_warning_reaches_the_ui_headlined_by_its_code() {
        let mut fsm = Fsm::new();
        let ready = Progress {
            warning: Some("The NVIDIA GPU could not be used".into()),
            warning_code: Some(myna_core::WARNING_GPU_UNAVAILABLE.into()),
            ..Progress::phase(PHASE_READY)
        };
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(TranscriptionEvent::Progress(ready)))),
            vec![
                OrchestratorEvent::Ready,
                OrchestratorEvent::Warning {
                    code: Some(myna_core::WARNING_GPU_UNAVAILABLE.into()),
                    notice: Failure::new(
                        "Using the CPU: GPU unavailable",
                        "The NVIDIA GPU could not be used"
                    ),
                },
            ]
        );
    }

    #[test]
    fn a_warning_without_a_known_code_is_shown_as_the_server_wrote_it() {
        let mut fsm = Fsm::new();
        let progress = Progress {
            warning: Some("Something is slow".into()),
            ..Progress::phase(PHASE_TRANSCRIBING)
        };
        let events = emitted(&fsm.on_input(Input::Backend(TranscriptionEvent::Progress(progress))));
        assert_eq!(
            events.last(),
            Some(&OrchestratorEvent::Warning {
                code: None,
                notice: Failure::new("Something is slow", "Something is slow"),
            })
        );
    }

    #[test]
    fn transcribing_phase_opens_gate_and_pings_liveness() {
        let mut fsm = Fsm::new();
        let actions = fsm.on_input(Input::Backend(progress(PHASE_TRANSCRIBING)));
        assert_eq!(
            emitted(&actions),
            vec![OrchestratorEvent::Ready, OrchestratorEvent::Transcribing]
        );
        assert_eq!(fsm.state().residency, Residency::Resident);
    }

    #[test]
    fn snippet_progress_opens_gate_and_surfaces_snippet() {
        // The Python fake adapter emits bare `progress(snippet=…)` (phase defaults
        // to transcribing) — this must both open the gate and surface UI text.
        let mut fsm = Fsm::new();
        let actions = fsm.on_input(Input::Backend(snippet("the quick")));
        assert_eq!(
            emitted(&actions),
            vec![
                OrchestratorEvent::Ready,
                OrchestratorEvent::Transcribing,
                OrchestratorEvent::Snippet("the quick".into()),
            ]
        );
    }

    // ---- §3A: audio waits for the model to be ready -----------------------

    #[test]
    fn edge_3a_the_gate_opens_only_once_resident() {
        let mut fsm = Fsm::new();
        assert!(!fsm.accepts_audio(), "unloaded");

        fsm.on_input(Input::Backend(progress(PHASE_PREPARING)));
        assert!(!fsm.accepts_audio(), "loading");

        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        assert!(fsm.accepts_audio(), "resident");
        let a = fsm.on_input(Input::Audio(chunk()));
        assert!(a.iter().any(is_forward));
        assert!(emitted(&a).is_empty());

        fsm.on_input(Input::EndOfAudio);
        assert!(!fsm.accepts_audio(), "finalizing");
    }

    #[test]
    fn audio_fed_before_readiness_is_refused_not_forwarded() {
        let mut fsm = Fsm::new();
        let a = fsm.on_input(Input::Audio(chunk()));
        assert!(!a.iter().any(is_forward));
        assert_eq!(emitted(&a), vec![OrchestratorEvent::AudioDropped]);
    }

    #[test]
    fn readiness_is_monotonic_within_an_utterance() {
        // A backend that reloads mid-utterance keeps getting audio: the gate
        // never closes again, and the UI is not told the model is loading.
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        assert!(fsm.on_input(Input::Audio(chunk())).iter().any(is_forward));

        assert!(emitted(&fsm.on_input(Input::Backend(progress(PHASE_PREPARING)))).is_empty());
        assert_eq!(fsm.state().residency, Residency::Resident);
        let a = fsm.on_input(Input::Audio(chunk()));
        assert!(a.iter().any(is_forward));
        assert!(emitted(&a).is_empty());
    }

    #[test]
    fn a_repeated_preparing_reports_loading_once() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_PREPARING)));
        assert!(emitted(&fsm.on_input(Input::Backend(progress(PHASE_PREPARING)))).is_empty());
        assert_eq!(fsm.state().residency, Residency::Loading);
    }

    #[test]
    fn a_stalled_backend_fails_the_session_and_is_aborted() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        fsm.on_input(Input::EndOfAudio);
        let a = fsm.on_input(Input::Stalled);
        assert!(matches!(a.first(), Some(Action::SendAbort)));
        let failure = Failure::new(
            "Model not responding",
            "the transcription service stopped responding",
        );
        let error = OrchestratorEvent::Error {
            code: "backend_unresponsive".into(),
            failure: failure.clone(),
        };
        assert_eq!(emitted(&a), vec![error]);
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Failed {
                code: "backend_unresponsive".into(),
                failure,
            })
        );
        assert!(fsm.on_input(Input::Stalled).is_empty());
    }

    // ---- §3B: error mid-stream ----------------------------------------------

    #[test]
    fn edge_3b_any_error_fails_the_session() {
        // Every backend error is terminal — the wire carries no disposition
        // (T31 open); when it does, the recoverable branch returns with it.
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        let a = fsm.on_input(Input::Backend(error("internal")));
        assert_eq!(
            emitted(&a),
            vec![OrchestratorEvent::Error {
                code: "internal".into(),
                failure: Failure::new("Transcription failed", "boom"),
            }]
        );
        assert_eq!(fsm.state().session, SessionState::Failed);
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Failed {
                code: "internal".into(),
                failure: Failure::new("Transcription failed", "boom"),
            })
        );
    }

    #[test]
    fn a_model_that_does_not_fit_fails_the_session_in_the_servers_words() {
        let mut fsm = Fsm::new();
        let a = fsm.on_input(Input::Backend(TranscriptionEvent::Error(ErrorData {
            code: myna_core::ERROR_OUT_OF_MEMORY.into(),
            message: "Not enough free memory to start base@gpu: it needs 3.5 GB.".into(),
        })));
        let failure = Failure::new(
            "Not enough free memory to start base@gpu: it needs 3.5 GB.",
            "Not enough free memory to start base@gpu: it needs 3.5 GB.",
        );
        assert_eq!(
            emitted(&a),
            vec![OrchestratorEvent::Error {
                code: "out_of_memory".into(),
                failure: failure.clone(),
            }]
        );
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Failed {
                code: "out_of_memory".into(),
                failure
            })
        );
    }

    /// A provider without its model says so explicitly (`model_not_installed`).
    /// The HUD names the missing model, not a generic transcription failure,
    /// and the server's message stays the detail.
    #[test]
    fn a_missing_model_fails_the_session_as_a_missing_speech_model() {
        let mut fsm = Fsm::new();
        let message = "the parakeet model is not installed; install it from Myna Settings";
        let a = fsm.on_input(Input::Backend(TranscriptionEvent::Error(ErrorData {
            code: myna_core::ERROR_MODEL_NOT_INSTALLED.into(),
            message: message.into(),
        })));
        let failure = Failure::new("The speech model is missing", message);
        assert_eq!(
            emitted(&a),
            vec![OrchestratorEvent::Error {
                code: "model_not_installed".into(),
                failure: failure.clone(),
            }]
        );
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Failed {
                code: "model_not_installed".into(),
                failure
            })
        );
    }

    // ---- §3C: commit-drain — COMMIT is not "done" ---------------------------

    #[test]
    fn edge_3c_commit_drain_tail_after_finish() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));

        // Stream, then release the hotkey.
        assert!(fsm.on_input(Input::Audio(chunk())).iter().any(is_forward));
        let a = fsm.on_input(Input::EndOfAudio);
        assert!(matches!(a.as_slice(), [Action::SendFinish]));
        assert_eq!(fsm.state().session, SessionState::Finalizing);

        // Tail finals arrive *after* finish — expected, not late/ignored.
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(final_seg("brown fox")))),
            vec![OrchestratorEvent::Final("brown fox".into())]
        );
        assert_eq!(fsm.state().session, SessionState::Finalizing);

        // Only `done` completes the utterance.
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(done("the quick brown fox")))),
            vec![OrchestratorEvent::Done("the quick brown fox".into())]
        );
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Completed {
                transcript: "the quick brown fox".into(),
            })
        );
    }

    #[test]
    fn a_language_the_backend_names_is_announced_before_its_text_and_only_when_it_changes() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        let heard = |text: &str, language: &str| {
            let TranscriptionEvent::Final(f) = committed_seg(text, 0) else {
                unreachable!()
            };
            Input::Backend(TranscriptionEvent::Final(TranscriptionFinal {
                language: Some(language.into()),
                ..f
            }))
        };
        assert_eq!(
            emitted(&fsm.on_input(heard("hola", "es"))),
            vec![
                OrchestratorEvent::Language("es".into()),
                OrchestratorEvent::Final("hola".into())
            ]
        );
        assert_eq!(
            emitted(&fsm.on_input(heard("amigo", "es"))),
            vec![OrchestratorEvent::Final("amigo".into())]
        );
        assert_eq!(
            emitted(&fsm.on_input(heard("hello", "en"))),
            vec![
                OrchestratorEvent::Language("en".into()),
                OrchestratorEvent::Final("hello".into())
            ]
        );
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(done("hello")))),
            vec![OrchestratorEvent::Done("hello".into())]
        );
    }

    #[test]
    fn a_language_named_on_a_draft_is_announced_before_the_draft() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        let draft = |text: &str, language: Option<&str>| {
            Input::Backend(TranscriptionEvent::Final(TranscriptionFinal {
                text: text.into(),
                disposition: myna_core::Disposition::Unstable,
                language: language.map(Into::into),
                ..Default::default()
            }))
        };
        assert_eq!(
            emitted(&fsm.on_input(draft("ni hao ma", Some("zh")))),
            vec![
                OrchestratorEvent::Language("zh".into()),
                OrchestratorEvent::Unstable("ni hao ma".into())
            ]
        );
        assert_eq!(
            emitted(&fsm.on_input(draft("ni hao ma ni hao", Some("zh")))),
            vec![OrchestratorEvent::Unstable("ni hao ma ni hao".into())]
        );
        assert_eq!(
            emitted(&fsm.on_input(draft("hm", None))),
            vec![OrchestratorEvent::Unstable("hm".into())]
        );
    }

    #[test]
    fn a_word_or_two_does_not_change_the_language() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        let draft = |text: &str, language: &str| {
            Input::Backend(TranscriptionEvent::Final(TranscriptionFinal {
                text: text.into(),
                disposition: myna_core::Disposition::Unstable,
                language: Some(language.into()),
                ..Default::default()
            }))
        };
        assert_eq!(
            emitted(&fsm.on_input(draft("Okay.", "yue"))),
            vec![OrchestratorEvent::Unstable("Okay.".into())]
        );
        assert_eq!(
            emitted(&fsm.on_input(draft("ni hao ma ni hao", "zh"))),
            vec![
                OrchestratorEvent::Language("zh".into()),
                OrchestratorEvent::Unstable("ni hao ma ni hao".into())
            ]
        );
        assert_eq!(
            emitted(&fsm.on_input(draft("Okay.", "yue"))),
            vec![OrchestratorEvent::Unstable("Okay.".into())]
        );
    }

    #[test]
    fn edge_3c_audio_after_finish_is_dropped_not_forwarded() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        fsm.on_input(Input::EndOfAudio);
        let a = fsm.on_input(Input::Audio(chunk()));
        assert!(!a.iter().any(is_forward));
        assert_eq!(emitted(&a), vec![OrchestratorEvent::AudioDropped]);
    }

    #[test]
    fn double_finish_is_idempotent() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        assert!(matches!(
            fsm.on_input(Input::EndOfAudio).as_slice(),
            [Action::SendFinish]
        ));
        // A second release does nothing.
        assert!(fsm.on_input(Input::EndOfAudio).is_empty());
        assert_eq!(fsm.state().session, SessionState::Finalizing);
    }

    // ---- abort + unexpected close -------------------------------------------

    #[test]
    fn abort_sends_abort_and_commits_nothing() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        let a = fsm.on_input(Input::Abort);
        assert!(matches!(a.as_slice(), [Action::SendAbort]));
        assert_eq!(fsm.outcome(), Some(SessionOutcome::Aborted));
        // Idempotent after terminal.
        assert!(fsm.on_input(Input::Abort).is_empty());
    }

    #[test]
    fn capture_failure_is_a_visible_failed_not_a_silent_abort() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        // Same wire effect as an abort (close, commit nothing) …
        let a = fsm.on_input(Input::CaptureFailed {
            fault: Failure::new(
                "Audio system error",
                "PipeWire capture stream error: node vanished mid-capture",
            ),
        });
        assert!(matches!(a.as_slice(), [Action::SendAbort]));
        // … but the outcome carries the diagnostic under a stable code.
        match fsm.outcome() {
            Some(SessionOutcome::Failed { code, failure }) => {
                assert_eq!(code, "capture_failed");
                assert_eq!(failure.headline, "Audio system error");
                assert!(failure.detail.contains("vanished mid-capture"));
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        // Idempotent after terminal.
        assert!(fsm
            .on_input(Input::CaptureFailed {
                fault: Failure::new("x", "again")
            })
            .is_empty());
    }

    // ---- a capture fault with audio behind it: salvage, then report --------

    /// Feed a fault mid-utterance and finish the way capture does: the audio
    /// already accepted, then end-of-audio.
    fn salvaging(fsm: &mut Fsm) -> Vec<Action> {
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        fsm.on_input(Input::Audio(chunk()));
        fsm.on_input(Input::CaptureLost { fault: lost() })
    }

    fn lost() -> Failure {
        Failure::new("Some audio lost", "some audio was lost: device vanished")
    }

    #[test]
    fn a_capture_fault_with_audio_behind_it_keeps_the_gate_open() {
        let mut fsm = Fsm::new();
        let a = salvaging(&mut fsm);
        assert_eq!(
            emitted(&a),
            vec![OrchestratorEvent::CaptureLost { fault: lost() }]
        );
        // Not terminal, not a gate change: the audio queued behind the fault
        // still has to go.
        assert_eq!(fsm.state().session, SessionState::Active);
        assert!(fsm.accepts_audio());
        assert!(fsm.on_input(Input::Audio(chunk())).iter().any(is_forward));
        assert_eq!(fsm.outcome(), None);
        // ...and the end of audio behind it finishes the utterance as a
        // release would.
        assert!(matches!(
            fsm.on_input(Input::EndOfAudio).as_slice(),
            [Action::SendFinish]
        ));
    }

    #[test]
    fn a_salvaged_transcript_is_committed_before_the_fault_is_reported() {
        let mut fsm = Fsm::new();
        salvaging(&mut fsm);
        fsm.on_input(Input::EndOfAudio);
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(final_seg("what I said")))),
            vec![OrchestratorEvent::Final("what I said".into())]
        );
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(done("what I said")))),
            vec![
                OrchestratorEvent::Done("what I said".into()),
                OrchestratorEvent::Error {
                    code: "capture_failed".into(),
                    failure: lost(),
                },
            ],
            "the transcript comes first, then the device that failed",
        );
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Failed {
                code: "capture_failed".into(),
                failure: lost(),
            })
        );
    }

    #[test]
    fn a_failure_while_salvaging_keeps_the_device_fault_too() {
        for (input, code, headline, primary) in [
            (
                Input::Backend(error("inference_failed")),
                "inference_failed",
                "Transcription failed",
                "boom",
            ),
            (
                Input::BackendClosed {
                    error: Some("reset".into()),
                },
                "connection_closed",
                "Model connection lost",
                "reset",
            ),
            (
                Input::Stalled,
                "backend_unresponsive",
                "Model not responding",
                "the transcription service stopped responding",
            ),
        ] {
            let mut fsm = Fsm::new();
            salvaging(&mut fsm);
            fsm.on_input(Input::EndOfAudio);
            fsm.on_input(input);
            match fsm.outcome() {
                Some(SessionOutcome::Failed { code: got, failure }) => {
                    assert_eq!(got, code, "the failure that ended it names itself");
                    assert_eq!(
                        failure.headline, headline,
                        "the primary failure heads it, not the device"
                    );
                    assert_eq!(
                        failure.detail,
                        format!("{primary} (some audio was lost: device vanished)"),
                        "the device fault was swallowed by {code}"
                    );
                }
                other => panic!("expected {code}, got {other:?}"),
            }
        }
    }

    #[test]
    fn only_the_fault_that_ended_capture_is_reported() {
        let mut fsm = Fsm::new();
        salvaging(&mut fsm);
        assert!(fsm
            .on_input(Input::CaptureLost {
                fault: Failure::new("x", "a later fault")
            })
            .is_empty());
        fsm.on_input(Input::EndOfAudio);
        fsm.on_input(Input::Backend(done("hi")));
        let Some(SessionOutcome::Failed { failure, .. }) = fsm.outcome() else {
            panic!("expected a failed session");
        };
        assert_eq!(failure, lost());
    }

    #[test]
    fn an_abort_while_salvaging_is_still_an_abort() {
        // A user cancel discards the utterance whatever the device did.
        let mut fsm = Fsm::new();
        salvaging(&mut fsm);
        assert!(matches!(
            fsm.on_input(Input::Abort).as_slice(),
            [Action::SendAbort]
        ));
        assert_eq!(fsm.outcome(), Some(SessionOutcome::Aborted));
    }

    #[test]
    fn a_capture_fault_after_the_session_ended_changes_nothing() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        fsm.on_input(Input::Backend(done("hi")));
        assert!(fsm
            .on_input(Input::CaptureLost {
                fault: Failure::new("x", "too late")
            })
            .is_empty());
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Completed {
                transcript: "hi".into()
            })
        );
    }

    #[test]
    fn unexpected_close_fails_the_session() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        let a = fsm.on_input(Input::BackendClosed {
            error: Some("reset".into()),
        });
        assert_eq!(
            emitted(&a),
            vec![OrchestratorEvent::Error {
                code: "connection_closed".into(),
                failure: Failure::new("Model connection lost", "reset"),
            }]
        );
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Failed {
                code: "connection_closed".into(),
                failure: Failure::new("Model connection lost", "reset"),
            })
        );
    }

    #[test]
    fn close_after_done_is_ignored() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        fsm.on_input(Input::Backend(done("hello")));
        // The backend closing right after `done` is expected, not a failure.
        assert!(fsm
            .on_input(Input::BackendClosed { error: None })
            .is_empty());
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Completed {
                transcript: "hello".into()
            })
        );
    }

    #[test]
    fn done_without_explicit_finish_completes() {
        // Some backends emit `done` in Active (no separate finish); still valid.
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        fsm.on_input(Input::Backend(done("hi")));
        assert_eq!(fsm.state().session, SessionState::Done);
    }

    #[test]
    fn late_events_after_terminal_are_ignored() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(error("internal")));
        assert_eq!(fsm.state().session, SessionState::Failed);
        // A stray final racing the close changes nothing.
        assert!(fsm
            .on_input(Input::Backend(final_seg("ignored")))
            .is_empty());
        assert!(fsm
            .on_input(Input::Audio(chunk()))
            .iter()
            .any(|a| matches!(a, Action::Emit(OrchestratorEvent::AudioDropped))));
    }

    // ---- T028-T030: streaming mode (feature 007) -----------------------------

    /// T028: committed deltas are emitted progressively as Final events,
    /// before the utterance's terminal — the streaming happy path.
    #[test]
    fn streaming_committed_segments_emit_progressively() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));

        // Two committed segments arrive mid-utterance (still Active, not yet
        // Finalizing) — each is surfaced immediately as a Final event.
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(committed_seg("Many ", 0)))),
            vec![OrchestratorEvent::Final("Many ".into())]
        );
        assert_eq!(fsm.state().session, SessionState::Active);

        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(committed_seg("little wrinkles ", 1)))),
            vec![OrchestratorEvent::Final("little wrinkles ".into())]
        );
        assert_eq!(fsm.state().session, SessionState::Active);
    }

    /// T029: a streaming utterance terminates correctly — committed deltas
    /// followed by Done; the accumulated transcript is the Done text.
    #[test]
    fn streaming_terminal_completes_after_committed_deltas() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));
        fsm.on_input(Input::Backend(committed_seg("Many ", 0)));
        fsm.on_input(Input::Backend(committed_seg("little wrinkles", 1)));

        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(done("Many little wrinkles")))),
            vec![OrchestratorEvent::Done("Many little wrinkles".into())]
        );
        assert_eq!(
            fsm.outcome(),
            Some(SessionOutcome::Completed {
                transcript: "Many little wrinkles".into(),
            })
        );
    }

    /// T033: unstable deltas are never emitted as committed Final text — they
    /// surface as Unstable events (display-only; injectors ignore them).
    #[test]
    fn streaming_unstable_deltas_are_not_committed() {
        let mut fsm = Fsm::new();
        fsm.on_input(Input::Backend(progress(PHASE_READY)));

        // Unstable hypothesis: NOT a Final — must not reach an injector.
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(unstable_seg("little wrinkles")))),
            vec![OrchestratorEvent::Unstable("little wrinkles".into())]
        );

        // A committed delta following the unstable one commits normally.
        assert_eq!(
            emitted(&fsm.on_input(Input::Backend(committed_seg("little wrinkles ", 0)))),
            vec![OrchestratorEvent::Final("little wrinkles ".into())]
        );
    }

    #[test]
    fn done_brings_its_timings_when_no_piece_did() {
        let segment = myna_core::Segment {
            start: 0.0,
            end: 1.0,
            text: "hello".into(),
            score: None,
        };
        let done = TranscriptionEvent::Done(TranscriptionFinal {
            segments: vec![segment.clone()],
            ..TranscriptionFinal::default()
        });
        let events = emitted(&Fsm::new().on_input(Input::Backend(done)));
        assert!(events.contains(&OrchestratorEvent::Segments(vec![segment])));
    }
}
