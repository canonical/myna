//! File outputs: a dictation appended to a file in the one folder the
//! `dictations` plug opens.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use gettextrs::gettext;
use myna_core::chains::{self, Chain, Sink};

/// The real home: the snap's own `$HOME` is not where the user's folders
/// are.
pub fn real_home() -> Option<PathBuf> {
    ["SNAP_REAL_HOME", "HOME"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Whether `chain` types into the field: when it has a Type output, or
/// when it has no file output (the other kinds are not delivered yet, and
/// a dictation is never silently dropped).
pub fn types(chain: &Chain) -> bool {
    let file = |o: &chains::Output| matches!(o.sink, Sink::File { .. });
    chain.outputs.iter().any(|o| o.sink == Sink::Type) || !chain.outputs.iter().any(file)
}

/// The distinct file names `chain` saves to, as stored.
fn files(chain: &Chain) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    for output in &chain.outputs {
        if let Sink::File { path } = &output.sink {
            if !names.contains(&path.as_str()) {
                names.push(path);
            }
        }
    }
    names
}

/// Append `text` and a newline to `name` in the folder under `home`,
/// creating the folder if it can.
fn append(home: &Path, name: &str, text: &str) -> io::Result<()> {
    let path = chains::output_file_path(home, name)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    if let Some(folder) = path.parent() {
        // Only the leaf: the plug does not reach its parent, so this
        // fails on a missing Documents and the user is told.
        if !folder.is_dir() {
            std::fs::create_dir(folder)?;
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(format!("{}\n", text.trim()).as_bytes())
}

/// Save `text` to every file output of `chain`. Returns what to tell the
/// user when any failed; the others are still written.
pub fn save(home: Option<&Path>, chain: &Chain, text: &str) -> Option<String> {
    let names = files(chain);
    if names.is_empty() || text.trim().is_empty() {
        return None;
    }
    let mut notice = None;
    for name in names {
        let result = match home {
            Some(home) => append(home, name, text),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        };
        if let Err(e) = result {
            myna_core::info_log!("process", "file output {name:?} failed: {e}");
            notice.get_or_insert_with(|| failure(&e));
        }
    }
    notice
}

/// A failure in the words the user is shown.
fn failure(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::InvalidInput => gettext("Not saved: the output's file name is not valid"),
        _ => gettext("Not saved: Myna cannot use the folder Documents/Myna"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::chains::Output;

    fn setup(sinks: Vec<Sink>) -> Chain {
        let mut chain = Chain::new("s", "S", vec![]);
        chain.outputs = sinks
            .into_iter()
            .map(|sink| Output {
                sink,
                steps: vec![],
            })
            .collect();
        chain
    }

    fn file(name: &str) -> Sink {
        Sink::File { path: name.into() }
    }

    fn home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("myna-deliver-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        home
    }

    #[test]
    fn only_a_file_output_types_nothing() {
        assert!(types(&setup(vec![Sink::Type])));
        assert!(types(&setup(vec![Sink::Type, file("a.txt")])));
        assert!(!types(&setup(vec![file("a.txt")])));
        assert!(types(&setup(vec![Sink::Clipboard])), "unsupported: typed");
    }

    #[test]
    fn each_dictation_is_a_line_and_the_folder_is_made() {
        let home = home("append");
        let chain = setup(vec![file("d.txt"), file("d.txt")]);
        assert_eq!(save(Some(&home), &chain, "One. "), None);
        assert_eq!(save(Some(&home), &chain, "Two."), None);
        let text = std::fs::read_to_string(home.join("Documents/Myna/d.txt")).unwrap();
        assert_eq!(text, "One.\nTwo.\n", "one entry per dictation");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_failure_is_reported_and_the_other_files_still_written() {
        let home = home("fail");
        let chain = setup(vec![file("../x"), file("ok.txt")]);
        assert!(save(Some(&home), &chain, "Hi.").is_some());
        assert!(home.join("Documents/Myna/ok.txt").exists());
        assert!(save(None, &setup(vec![file("a")]), "Hi.").is_some());
        let missing = std::env::temp_dir().join("myna-deliver-no-such-home");
        assert!(save(Some(&missing), &setup(vec![file("a")]), "Hi.").is_some());
        assert_eq!(save(Some(&home), &chain, "  "), None, "nothing to save");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
