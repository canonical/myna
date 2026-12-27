//! Core types and the JSON wire codec for the myna dictation orchestrator.
//!
//! This crate is the Rust mirror of Python `myna.core`: the event vocabulary,
//! session config, protocol version, and audio types that make up the
//! client↔service contract over a transport. The orchestrator (plan Workstream
//! G) speaks the *existing* ws+unix wire first (against the running Python
//! `myna-server`), with IE115 event names layered on later (T43) — so the wire
//! shapes here must match the Python side exactly (verified against golden
//! frames captured from `myna.core` in the module tests).
//!
//! Wire framing (see Python `myna/core/transport_ws.py`):
//! - Control frames carry a `"type"` key (`session.start`, `session.finish`,
//!   `capabilities.query`, `session.created`) — see [`control`].
//! - Transcript events carry an `"event"` key (`{"event": …, "data": {…}}`) —
//!   see [`events`]. That key is how a reader tells the two apart.
//! - PCM audio travels as raw binary frames (not JSON), so [`audio::PcmChunk`]
//!   has no serde impl.

pub mod activity;
pub mod audio;
pub mod capabilities;
pub mod capture;
pub mod control;
pub mod debug;
pub mod diarization;
pub mod events;
pub mod idle_exit;
pub mod join;
pub mod language;
pub mod locale;
pub mod mode;
pub mod packaging;
pub mod protocol;
pub mod provider_env;
pub mod provider_trust;
pub mod retraction;
pub mod session;
pub mod socket;
pub mod sound;
pub mod speech_models;
pub mod store;
pub mod transcript;
pub mod voice_wire;
pub mod word_diff;
pub mod zone;

pub use audio::{AudioFormat, PcmChunk};
pub use capabilities::Capabilities;
pub use capture::{
    AudioSource, CaptureError, CaptureHealth, CaptureHealthStream, CaptureStream, StopHandle,
};
pub use control::{ClientControl, ServerControl};
pub use events::{
    Disposition, ERROR_OUT_OF_MEMORY, ErrorData, PHASE_PREPARING, PHASE_READY, PHASE_TRANSCRIBING,
    Progress, Segment, StreamingMode, TranscriptionEvent, TranscriptionFinal,
    WARNING_GPU_UNAVAILABLE, WARNING_MEMORY_PRESSURE, WARNING_UNSUPPORTED_LANGUAGE, WireError,
};
pub use mode::{EffectiveMode, ModeSource, effective_mode, streams_by_default};
pub use protocol::PROTOCOL_VERSION;
pub use session::{
    Commit, KEYWORDS_MAX_ENTRIES, KEYWORDS_MAX_ENTRY_CHARS, SessionConfig, normalize_keywords,
};
pub use sound::SoundSet;
