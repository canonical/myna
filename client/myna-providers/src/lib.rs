//! Clients of Myna's providers and the pipeline that runs a processing graph
//! through them, for any process: the daemon, the `myna` command line, a
//! batch tool. No desktop session, bus or toolkit is needed.
//!
//! - [`text`]: `myna-text-v1` (wire, catalog of what providers serve, the
//!   graph's steps run on a piece of text).
//! - [`voice`]: `myna-voice-v1`, reading text aloud.
//! - [`diarization`]: `myna-diarization-v1`, speaker turns.
//! - [`engines`]: what each connected speech model offers.
//! - [`deliver`]: outputs other than typing.
//! - [`hold`]: text a graph may still change, held until it is settled.

pub mod deliver;
pub mod diarization;
pub mod engines;
pub mod hold;
pub mod progress;
pub mod text;
pub mod voice;

pub use progress::{Cancel, Ending, Progress};
