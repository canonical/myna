//! The HUD host for sessions with no shell extension (Xfce, Plasma): a
//! supervisor that runs `myna-hud --host x11` or `--host layer-shell`, and the
//! captions window with the same `--host`, only while the dictation daemon
//! owns its bus name, so neither blocks a snap refresh while idle (issue #38). It is the GNOME extension's role
//! (`extensions/myna-shell/host.js`) elsewhere, started by an XDG autostart
//! entry.

pub mod daemon_yield;
pub mod escape;
pub mod launch;
pub mod machine;
pub mod run;
pub mod snapd;

pub use myna_control::daemon_packaging::{DAEMON_BUS_NAME, DAEMON_OBJECT_PATH};
