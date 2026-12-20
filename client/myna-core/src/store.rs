//! Where the settings keyfile and the history beside it live.
//!
//! Standard XDG rules and nothing else: packagings that keep the store
//! elsewhere (the snap) say so through the environment they launch with.

use std::ffi::OsString;
use std::path::PathBuf;

/// The glib keyfile store: `$MYNA_CONFIG_DIR`, else `$XDG_CONFIG_HOME`, else
/// `$HOME/.config`, plus `glib-2.0/settings/keyfile`. Relative values are
/// ignored, as XDG says.
pub fn keyfile_path_from(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let config_dir = absolute("MYNA_CONFIG_DIR")
        .or_else(|| absolute("XDG_CONFIG_HOME"))
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))?;
    Some(config_dir.join("glib-2.0/settings/keyfile"))
}

/// [`keyfile_path_from`] over the process environment.
pub fn keyfile_path() -> Option<PathBuf> {
    keyfile_path_from(|name| std::env::var_os(name))
}

/// The dictation record, a sibling of the keyfile.
pub fn history_beside(keyfile: &std::path::Path) -> PathBuf {
    keyfile.with_file_name("history.jsonl")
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

    const TAIL: &str = "glib-2.0/settings/keyfile";

    #[test]
    fn defaults_to_the_home_config_directory() {
        assert_eq!(
            keyfile_path_from(env(&[("HOME", "/home/ada")])),
            Some(PathBuf::from("/home/ada/.config").join(TAIL))
        );
    }

    #[test]
    fn xdg_config_home_beats_home() {
        assert_eq!(
            keyfile_path_from(env(&[("HOME", "/home/ada"), ("XDG_CONFIG_HOME", "/x/cfg")])),
            Some(PathBuf::from("/x/cfg").join(TAIL))
        );
    }

    #[test]
    fn myna_config_dir_beats_xdg_config_home() {
        assert_eq!(
            keyfile_path_from(env(&[
                ("HOME", "/home/ada"),
                ("XDG_CONFIG_HOME", "/x/cfg"),
                ("MYNA_CONFIG_DIR", "/m/cfg"),
            ])),
            Some(PathBuf::from("/m/cfg").join(TAIL))
        );
    }

    #[test]
    fn relative_directories_are_ignored() {
        assert_eq!(
            keyfile_path_from(env(&[
                ("HOME", "/home/ada"),
                ("XDG_CONFIG_HOME", "rel"),
                ("MYNA_CONFIG_DIR", "rel"),
            ])),
            Some(PathBuf::from("/home/ada/.config").join(TAIL))
        );
    }

    #[test]
    fn a_snap_environment_alone_does_not_move_the_store() {
        assert_eq!(
            keyfile_path_from(env(&[
                ("HOME", "/home/ada"),
                ("SNAP_USER_COMMON", "/home/ada/snap/myna/common"),
                ("GSETTINGS_BACKEND", "keyfile"),
            ])),
            Some(PathBuf::from("/home/ada/.config").join(TAIL))
        );
    }

    #[test]
    fn nothing_set_has_no_store() {
        assert_eq!(keyfile_path_from(env(&[])), None);
    }

    #[test]
    fn history_sits_beside_the_keyfile() {
        assert_eq!(
            history_beside(&PathBuf::from("/c").join(TAIL)),
            PathBuf::from("/c/glib-2.0/settings/history.jsonl")
        );
    }
}
