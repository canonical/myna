//! Audio-capture adapter for the myna dictation service.
//!
//! One public type, [`CaptureSource`], implements the `myna_core`
//! [`AudioSource`] trait over a pluggable [`CaptureBackend`]:
//!
//! ```text
//! device ─▶ CaptureBackend ─▶ Producer::push(bytes)
//!             │ re-chunk to whole-frame ~100 ms chunks
//!             │ update stats tap (RMS/peak/clip, §8)
//!             ▼
//!     bounded buffer (never drops, §6)
//!             ▼
//!     CaptureStream  ◀── drained when the consumer chooses
//! ```
//!
//! Invariants: the client owns capture and pushes PCM;
//! the source produces **exactly** its configured [`AudioFormat`] (the backend
//! owns conversion); audio never persists — a bounded in-memory ring only,
//! discarded on session end; no content logged (the stats tap carries levels
//! and counters, never samples).
//!
//! The pre-ready requirement (§6): `capture()` is the hotkey press — the ring
//! fills immediately; the consumer defers draining until the model is `ready`,
//! so nothing said during a cold load is lost. The buffer never drops: past
//! its (generous) bound the stream ends with an `Overloaded` fault instead.
//!
//! Backends: [`ScriptedBackend`] (the permanent fake fixture, T50) and
//! [`PipeWireBackend`] (native `pipewire-rs`, T52 — node/channel selection +
//! live device enumeration, no fork; the sole live-capture backend since the
//! `pw-record` subprocess was retired, FR-016). Real DSP (noise suppression
//! etc.) is `PipeWire`
//! filter-chain territory upstream of the capture node — this crate observes,
//! it never transforms (§10).
//!
//! The one output path is [`playback`]: short one-shot cues, never the
//! microphone's audio.

mod backend;
#[cfg(feature = "cues")]
pub mod cues;
mod devices;
mod fake;
pub mod media;
mod native;
mod nodes;
pub mod output;
pub mod playback;
mod ring;
mod snr;
mod source;
mod stats;
mod voice;

pub use backend::{CaptureBackend, CaptureRole, CaptureSpec, Producer, Target, TargetKind};
pub use devices::{InputDevice, InputDevices};
pub use fake::{ScriptedBackend, Step};
pub use native::PipeWireBackend;
pub use nodes::{AudioNode, AudioNodes, Choice, NodeKind, Resolved, group, resolve};
pub use source::{CaptureSource, CaptureSourceBuilder};
pub use stats::AudioStats;

// The consumer contract this crate implements, re-exported for convenience.
pub use myna_core::{AudioFormat, AudioSource, CaptureError, CaptureStream, PcmChunk, StopHandle};
