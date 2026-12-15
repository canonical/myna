//! Session keys: a key Myna takes from the focused application for as long
//! as a dictation is being processed, and gives back after.
//!
//! The only key is Escape, which ends a wait on a step (once) or the
//! dictation (twice). A key is held only while a session needs it, since
//! Escape belongs to the application the user is dictating into at every
//! other time. The backend reports presses and nothing more: what a press
//! means is the caller's.

use crate::subscription::Subscription;

/// A key a session may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
}

/// What the desktop lets Myna do with keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionKeysCapabilities {
    /// A key can be taken from the focused application. Where it cannot,
    /// Escape never reaches Myna and the user ends a step by other means.
    pub grab: bool,
}

/// Why a key was not taken.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GrabError {
    /// The desktop has no way to take a key, or it cannot be reached.
    #[error("keys cannot be grabbed here: {0}")]
    Unavailable(String),
    /// The desktop refused: another client holds the key.
    #[error("the key is held by something else: {0}")]
    Refused(String),
}

pub trait SessionKeys {
    fn capabilities(&self) -> SessionKeysCapabilities;

    /// Take `key` from whichever application has the focus: from now until
    /// the returned subscription is dropped, a press goes to `on_press`,
    /// once per physical press (a held key's repeats are not presses), and
    /// to no application. Dropping gives the key back at once. `on_press`
    /// may run on any thread. Fails with [`GrabError::Unavailable`] when
    /// `capabilities().grab` is false.
    fn grab(
        &self,
        key: Key,
        on_press: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Subscription, GrabError>;
}

/// The backend of a desktop that cannot take a key.
#[derive(Debug)]
pub struct NoSessionKeys;

impl SessionKeys for NoSessionKeys {
    fn capabilities(&self) -> SessionKeysCapabilities {
        SessionKeysCapabilities { grab: false }
    }

    fn grab(
        &self,
        _key: Key,
        _on_press: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Subscription, GrabError> {
        Err(GrabError::Unavailable(
            "not supported by this desktop".into(),
        ))
    }
}
