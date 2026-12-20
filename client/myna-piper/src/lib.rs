//! A `myna-voice-v1` provider (`myna_core::voice_wire`): the Piper voices
//! installed beside it, served to the Myna daemon over a Unix socket.
//!
//! The voices are VITS graphs run on ONNX Runtime; text becomes phonemes
//! through the `espeak-ng` program. No Piper code is involved.

mod adapters;
pub mod phonemes;
pub mod server;
pub mod share;
pub mod synth;
pub mod voices;
