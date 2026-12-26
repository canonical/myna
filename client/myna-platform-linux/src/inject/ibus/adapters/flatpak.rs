//! A Flatpak sandbox has a private pid namespace: the `IBus` daemon's pid in
//! its address file names a process the sandbox cannot see.

/// Where a Flatpak sandbox describes itself.
const INFO: &str = "/.flatpak-info";

/// Whether the daemon pids of the host are visible in `/proc`.
pub(in crate::inject::ibus) fn host_pids_visible() -> bool {
    !std::path::Path::new(INFO).exists()
}
