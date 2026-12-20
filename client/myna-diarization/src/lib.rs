//! A `myna-diarization-v1` provider: Nemotron 3 Diarization behind a Unix
//! socket. Speaker state lives in RAM for one session only.

mod adapters;
pub mod engine;
pub mod server;
pub mod share;
