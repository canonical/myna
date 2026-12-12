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
pub mod captions_look;
pub mod capture;
pub mod command_output;
pub mod control;
pub mod debug;
pub mod diarization;
pub mod engines;
pub mod events;
pub mod features;
pub mod graph_store;
pub mod graphs;
pub mod history;
pub mod join;
pub mod language;
pub mod locale;
pub mod mode;
pub mod protocol;
pub mod retraction;
pub mod session;
pub mod settings;
pub mod socket;
pub mod step_options;
pub mod table_diff;
pub mod text;
pub mod text_wire;
pub mod topology;
pub mod transcript;
pub mod voice_wire;
pub mod word_diff;

pub use audio::{AudioFormat, PcmChunk};
pub use capabilities::Capabilities;
pub use capture::{
    AudioSource, CaptureError, CaptureHealth, CaptureHealthStream, CaptureStream, StopHandle,
};
pub use control::{ClientControl, ServerControl};
pub use events::{
    Disposition, ErrorData, Progress, Segment, StreamingMode, TranscriptionEvent,
    TranscriptionFinal, WireError, ERROR_MODEL_NOT_INSTALLED, ERROR_OUT_OF_MEMORY, PHASE_PREPARING,
    PHASE_READY, PHASE_TRANSCRIBING, WARNING_GPU_UNAVAILABLE, WARNING_MEMORY_PRESSURE,
};
pub use mode::{effective_mode, streams_by_default, EffectiveMode, ModeSource};
pub use protocol::PROTOCOL_VERSION;
pub use session::{
    normalize_keywords, SessionConfig, KEYWORDS_MAX_ENTRIES, KEYWORDS_MAX_ENTRY_CHARS,
};
pub use settings::{Settings, SettingsWatch, SoundSet};
