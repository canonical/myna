//! Concrete Linux desktop backends for the `myna-platform` contracts, linking
//! no GUI toolkit, so the daemon, Settings and command-line tools share them.

pub mod activation;
pub mod bind;
pub mod command;
pub mod components;
pub mod inject;

/// The `GLib` log domain of the backends' messages.
pub const LOG_DOMAIN: &str = "myna-platform-linux";
