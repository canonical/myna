//! The developer option that keeps what the captions hear: whether it is on
//! and the folder the person chose for it.

use std::path::{Path, PathBuf};

use crate::settings::Store;

/// Whether the audio is saved.
pub const KEY_SAVE: &str = "captions-save-audio";
/// The chosen folder, and where the document portal shows it to the daemon.
pub const KEY_FOLDER: &str = "captions-audio-folder";

/// Where the daemon saves the audio now: none while the option is off or no
/// folder was ever granted.
pub(crate) fn from_store(store: &Store) -> Option<PathBuf> {
    if !store.flag(KEY_SAVE)? {
        return None;
    }
    let (_, grant) = store.stored_pair(KEY_FOLDER)?;
    Some(PathBuf::from(grant)).filter(|grant| grant.is_absolute())
}

/// A name for a recording of the setup called `setup` that starts now, such
/// as `Firefox 2026-12-18 23-26-20`, safe as a file name.
pub fn recording_name(setup: &str) -> String {
    let setup: String = setup
        .chars()
        .map(|c| if c == '/' || c.is_control() { '-' } else { c })
        .take(60)
        .collect();
    let setup = setup
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end();
    let setup = if setup.is_empty() { "Captions" } else { setup };
    let now = gio::glib::DateTime::now_local()
        .and_then(|t| t.format("%Y-%m-%d %H-%M-%S"))
        .map_or_else(|_| "undated".to_owned(), |t| t.to_string());
    format!("{setup} {now}")
}

/// Whether the chosen folder can still be found.
pub fn reachable(folder: &Path) -> bool {
    folder.is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setups_name_cannot_lead_out_of_the_folder() {
        for (setup, starts) in [
            ("Firefox", "Firefox 2"),
            ("../../etc", "-..-etc 2"),
            (". ./x", "-x 2"),
            (" .. ", "Captions 2"),
            ("a\nb", "a-b 2"),
            ("", "Captions 2"),
        ] {
            let name = recording_name(setup);
            assert!(name.starts_with(starts), "{setup:?} gave {name:?}");
            assert_eq!(Path::new(&name).components().count(), 1);
        }
        let long = recording_name(&"语".repeat(300));
        assert!(long.len() < 240, "fits a file name: {}", long.len());
    }
}
