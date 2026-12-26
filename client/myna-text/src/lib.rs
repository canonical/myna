//! A `myna-text-v1` provider: the text models installed beside it, served
//! to the Myna daemon over a Unix socket.

mod adapters;
pub mod bergamot;
mod commands;
mod format;
pub mod models;
pub mod opencc;
#[cfg(test)]
mod properties;
pub mod provider;
mod removals;
mod rule;
pub mod share;
#[cfg(feature = "test-steps")]
mod slow;
pub mod tagger;

use models::Build;

/// The kinds of model this provider runs.
pub const KINDS: &[(&str, Build)] = &[
    ("opencc", opencc::build),
    ("disfluency-tagger", tagger::build),
    ("bergamot", bergamot::build),
    ("format", format::build),
    ("commands", commands::build),
    #[cfg(feature = "test-steps")]
    ("slow", slow::build),
];
