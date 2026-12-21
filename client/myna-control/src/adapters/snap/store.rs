//! The settings store of the paired snap daemon.
//!
//! Settings ships as a deb and runs unconfined, while the daemon it
//! configures runs in the snap with its store under `$SNAP_USER_COMMON`.
//! Unless the environment names a store (`$MYNA_CONFIG_DIR`, or the snap's own
//! `GSETTINGS_BACKEND=keyfile` with `XDG_CONFIG_HOME`), that is the file to
//! open: anything else would edit a file nothing reads.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

pub fn keyfile_path_from(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let named = env("MYNA_CONFIG_DIR").is_some()
        || env("GSETTINGS_BACKEND").as_deref() == Some(OsStr::new("keyfile"));
    if named {
        return myna_core::store::keyfile_path_from(env);
    }
    let common = env("SNAP_USER_COMMON")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|home| PathBuf::from(home).join("snap/myna/common")))?;
    Some(common.join(".config/glib-2.0/settings/keyfile"))
}

pub fn keyfile_path() -> Option<PathBuf> {
    keyfile_path_from(|name| std::env::var_os(name))
}

pub fn history_path() -> Option<PathBuf> {
    keyfile_path().map(|keyfile| myna_core::store::history_beside(&keyfile))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn unpackaged_settings_open_the_snap_daemons_store() {
        assert_eq!(
            keyfile_path_from(env(&[("HOME", "/home/ada")])),
            Some(PathBuf::from(
                "/home/ada/snap/myna/common/.config/glib-2.0/settings/keyfile"
            ))
        );
    }

    #[test]
    fn snap_user_common_names_the_store_inside_the_snap() {
        assert_eq!(
            keyfile_path_from(env(&[
                ("SNAP_USER_COMMON", "/snap/common"),
                ("HOME", "/home/ada"),
            ])),
            Some(PathBuf::from(
                "/snap/common/.config/glib-2.0/settings/keyfile"
            ))
        );
    }

    #[test]
    fn the_snaps_keyfile_environment_is_followed() {
        assert_eq!(
            keyfile_path_from(env(&[
                ("GSETTINGS_BACKEND", "keyfile"),
                ("XDG_CONFIG_HOME", "/custom/cfg"),
                ("HOME", "/home/ada"),
            ])),
            Some(PathBuf::from("/custom/cfg/glib-2.0/settings/keyfile"))
        );
    }

    #[test]
    fn myna_config_dir_overrides_the_snap_store() {
        assert_eq!(
            keyfile_path_from(env(&[
                ("MYNA_CONFIG_DIR", "/m/cfg"),
                ("SNAP_USER_COMMON", "/snap/common"),
                ("HOME", "/home/ada"),
            ])),
            Some(PathBuf::from("/m/cfg/glib-2.0/settings/keyfile"))
        );
    }

    #[test]
    fn nothing_set_has_no_store() {
        assert_eq!(keyfile_path_from(env(&[])), None);
    }
}
