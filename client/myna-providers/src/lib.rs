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
//! - [`controller`]: the dictation session loop, which types what a
//!   trigger's presses record through an injector, holds text the graph is
//!   still changing and tells an indicator how it goes.
//! - [`pipeline`]: the graph run on each piece of text, with the dictation's
//!   record, outputs and file jobs ([`files`]).
//! - [`activity`]: what a long phase is doing, and when to say so.

pub mod activity;
pub mod controller;
pub mod deliver;
pub mod diarization;
pub mod engines;
pub mod files;
pub mod hold;
pub mod indicator;
pub mod live;
pub mod noise;
pub mod pipeline;
pub mod progress;
pub mod tape;
pub mod text;
pub mod voice;

pub use progress::{Cancel, Ending, Progress};
