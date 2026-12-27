//! Concrete Linux desktop backends for the `myna-platform` contracts, linking
//! no GUI toolkit, so the daemon, Settings and command-line tools share them.
//! Each family is a feature, so a process links only the ones it uses.

#[cfg(feature = "activation")]
pub mod activation;
#[cfg(feature = "inject")]
pub mod bind;
#[cfg(feature = "components")]
pub mod command;
#[cfg(feature = "components")]
pub mod components;
#[cfg(feature = "inject")]
pub mod inject;
#[cfg(feature = "session-keys")]
pub mod session_keys;

/// The `GLib` log domain of the backends' messages.
#[cfg(feature = "components")]
pub const LOG_DOMAIN: &str = "myna-platform-linux";
