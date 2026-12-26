//! Orchestrator subsystem — the client-side dictation brain (plan Workstream G).
//!
//! This crate holds the two-region async FSM: the per-connection session track
//! (CREATED → ACTIVE → FINALIZING → DONE) running orthogonally to model
//! residency (UNLOADED → LOADING → RESIDENT), with the accept-gate
//! (`ACTIVE ∧ RESIDENT`) holding audio in capture until the model is ready,
//! and commit-drain (COMMIT ≠ done). Every backend error is terminal (the wire carries no disposition; a
//! T31 recoverable axis must arrive on the wire before a retry path returns).
//!
//! Every external boundary is a trait with a mock, so the FSM is buildable and
//! testable before the real audio adapter (Matias) and IE115 inference snap
//! (Ivano) land:
//! - [`backend::BackendClient`] — the inference service (T39). First impl:
//!   [`backend::ws_unix::WsUnixBackend`], speaking the existing `myna.core`
//!   ws+unix wire against the running Python `myna-server`; the in-process
//!   `backend::fake::FakeBackend` (T40, the `test-support` feature) is the scripted regression fixture.
//! - [`audio::AudioSource`] — capture (T41), mocked by [`audio::WavFileSource`];
//!   the real `PipeWire` adapter implements the `myna-core` capture contract.
//! - [`trigger::Trigger`] / [`sink::TextSink`] — hotkey and injector (T41),
//!   mocked by [`trigger::StdinTrigger`] / [`sink::StdoutSink`]; the desktop's
//!   control socket and `IBus` injector (T22) implement the traits.
//!
//! Status: `myna-core` (wire contract, T38), the backend seam (T39), the
//! two-region FSM + async driver (T40, [`fsm`] / [`driver`]), and the boundary
//! mocks + one-utterance runner (T41, [`audio`] / [`trigger`] / [`sink`] /
//! [`runner`], wired in `myna testbed`) have all landed.

pub mod audio;
pub mod backend;
pub use myna_clock as clock;
pub mod driver;
pub mod failure;
pub mod fsm;
pub mod i18n;
pub mod runner;
pub mod sink;
mod task;
pub mod trigger;

pub use audio::{AudioSource, CaptureError, CaptureStream, StopHandle, WavFileSource};
#[cfg(any(test, feature = "test-support"))]
pub use backend::fake::FakeBackend;
pub use backend::{
    BackendClient, BackendError, BackendEvents, BackendHandle, BackendSink, Outbound,
    ws_unix::{CAPABILITIES_TIMEOUT, WsUnixBackend, query_capabilities},
    ws_unix_ie115::WsUnixIe115Backend,
};
pub use driver::{BACKEND_PROGRESS_TIMEOUT, OrchestratorControl, OrchestratorInput, run_session};
pub use failure::Failure;
pub use fsm::{
    Action, Fsm, FsmState, Input, OrchestratorEvent, Residency, SessionOutcome, SessionState,
};
pub use myna_core;
pub use runner::run_dictation;
pub use sink::{CollectingSink, StdoutSink, TextSink};
pub use trigger::{ScriptedTrigger, StdinTrigger, Trigger, TriggerEdge};
