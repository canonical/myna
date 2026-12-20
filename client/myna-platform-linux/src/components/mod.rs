//! The desktop pieces Myna needs beside its own processes: GNOME's Shell
//! extension, and the `IBus` setup and HUD host autostart of Xfce and Plasma,
//! behind `myna_platform::components::Components`.

pub mod extension;
pub mod gnome;
pub mod host;
pub mod kde;
pub mod xfce;
