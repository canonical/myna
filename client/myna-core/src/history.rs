//! The record of past dictations: one JSON line per dictation, as
//! heard and as typed, beside the settings store and readable by its owner
//! alone. The daemon appends while `processing-history` is on.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const KEY_PROCESSING_HISTORY: &str = "processing-history";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Seconds since the epoch, when the dictation ended.
    pub time: u64,
    pub heard: String,
    /// What was typed, or would have been.
    pub typed: String,
    /// The chain that ran: its id, and its name then; empty for none.
    pub chain: (String, String),
    /// What each step did, in order, every piece of the dictation.
    pub steps: Vec<Step>,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub task: String,
    /// The model that answered, by id.
    pub model: String,
    pub ms: u64,
    /// Why its answer was not used; none when it was.
    pub skipped: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    #[default]
    Typed,
    /// Focus left the field first: nothing, or not all of it, was typed.
    FocusLost,
    /// The dictation was cancelled with text still held.
    Cancelled,
}

/// The record, beside the settings store.
pub fn path() -> Option<PathBuf> {
    Some(crate::settings::store_path()?.with_file_name("history.jsonl"))
}

/// Add `entry` to the record at `path`, creating it for its owner alone.
pub fn append(path: &Path, entry: &Entry) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut line = serde_json::to_string(entry)?;
    line.push('\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?
        .write_all(line.as_bytes())
}

/// The record at `path`, newest first; a line this reader cannot parse is
/// left out.
pub fn read(path: &Path) -> Vec<Entry> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let entries = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok());
    let mut entries: Vec<Entry> = entries.collect();
    entries.reverse();
    entries
}

/// Forget every entry of the record at `path`.
pub fn clear(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn entries_append_as_lines_the_owner_alone_reads() {
        let dir = std::env::temp_dir().join(format!("myna-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("history.jsonl");
        let entry = Entry {
            heard: "um hi".into(),
            typed: "Hi.".into(),
            chain: ("c1".into(), "Tidy".into()),
            ..Entry::default()
        };
        append(&path, &entry).unwrap();
        append(
            &path,
            &Entry {
                outcome: Outcome::FocusLost,
                ..entry.clone()
            },
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<Entry> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0], entry);
        assert!(text
            .lines()
            .nth(1)
            .unwrap()
            .contains("\"outcome\":\"focus-lost\""));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);

        std::fs::write(&path, format!("{text}{{\n")).unwrap();
        let read = read(&path);
        assert_eq!(read.len(), 2);
        assert_eq!(
            (read[0].outcome, read[1].outcome),
            (Outcome::FocusLost, Outcome::Typed)
        );
        clear(&path).unwrap();
        assert!(super::read(&path).is_empty());
        clear(&path).unwrap();
    }
}
