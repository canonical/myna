//! Global shortcut backends: GNOME's media-keys, Xfce's xfconf and Plasma's
//! kglobalaccel, each behind `myna_platform::activation::Activation`.

pub mod applications;
pub mod commands;
pub mod dbus;
pub mod gnome;
pub mod kde;
pub mod xfce;
pub mod xfconf;

mod adapters;
