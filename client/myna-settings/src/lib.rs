//! GSettings/GIO persistence and session-locale adapters for Myna.
//!
//! Holds the GLib/GIO-backed settings store ([`settings`]), dictation history
//! persistence ([`history`]), captions appearance persistence
//! ([`captions_look`]), the saved captions audio ([`captions_audio`]),
//! how far captions scroll back ([`captions_scrollback`]),
//! `GSettings` graph-store helpers ([`graphs`]), and session locale/language
//! readers ([`locale`], [`language`]). Pure domain types and wire codecs stay
//! in `myna-core` without GLib/GIO.

pub mod captions_audio;
pub mod captions_look;
pub mod captions_scrollback;
pub mod graphs;
pub mod history;
pub mod language;
pub mod locale;
pub mod settings;

pub use myna_core::SoundSet;
pub use settings::{Settings, SettingsWatch};
