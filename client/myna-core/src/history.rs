//! The record of past dictations: one JSON line per dictation, as
//! heard and as typed, beside the settings store and readable by its owner
//! alone. The daemon appends while `processing-history` is on, and each
//! append forgets what is older than the user keeps it for ([`keep`]).

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const KEY_PROCESSING_HISTORY: &str = "processing-history";

pub const KEY_KEEP: &str = "processing-history-keep";
pub const KEY_KEEP_UNIT: &str = "processing-history-keep-unit";

/// How long a dictation stays in the record unless the user says otherwise.
pub const DEFAULT_KEEP_SECS: u64 = 30 * DAY;

const DAY: u64 = 24 * 3600;

/// The units the keep time is counted in, as stored.
pub const UNITS: [&str; 5] = ["minutes", "days", "weeks", "months", "years"];

/// Seconds `count` of `unit` last: a month is 30 days, a year 365. An
/// unknown unit counts days, a count below one counts one.
pub fn keep(count: u32, unit: &str) -> u64 {
    let per = match unit {
        "minutes" => 60,
        "weeks" => 7 * DAY,
        "months" => 30 * DAY,
        "years" => 365 * DAY,
        _ => DAY,
    };
    u64::from(count.max(1)) * per
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Seconds since the epoch, when the dictation ended.
    pub time: u64,
    pub heard: String,
    /// What was typed, or would have been.
    pub typed: String,
    /// The graph that ran: its id, and its name then; empty for none.
    // Stored under its old name; existing history lines keep reading.
    #[serde(rename = "chain")]
    pub graph: (String, String),
    /// What each step did, in order, every piece of the dictation.
    pub steps: Vec<Step>,
    /// The language the steps ran on: what the speech model heard, else the
    /// spoken-language setting, else the system's. Empty in older records.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    pub outcome: Outcome,
    /// Whether each output that is not typing took the text; empty when
    /// the setup has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<Delivered>,
}

/// One output's handling of a dictation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivered {
    /// `file:<name>` or `speak`.
    pub output: String,
    pub ok: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub task: String,
    /// The model that answered, by id.
    pub model: String,
    pub ms: u64,
    /// Why its answer was not used; none when it was.
    pub skipped: Option<String>,
    /// The text the step was given and the text it answered with, so the
    /// record can show what the step changed. Empty in older records; a
    /// rejected answer is kept beside `skipped`, showing why it was not used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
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

/// Drop the lines of the record at `path` older than `keep` seconds before
/// `now`. A line this reader cannot parse is kept: its age is unknown.
fn expire(path: &Path, now: u64, keep: u64) -> std::io::Result<()> {
    #[derive(Deserialize)]
    struct Time {
        time: u64,
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    let cutoff = now.saturating_sub(keep);
    let current =
        |line: &&str| serde_json::from_str::<Time>(line).map_or(true, |entry| entry.time >= cutoff);
    let kept: Vec<&str> = text.lines().filter(current).collect();
    if kept.len() == text.lines().count() {
        return Ok(());
    }
    let mut rest = kept.join("\n");
    if !rest.is_empty() {
        rest.push('\n');
    }
    let scratch = path.with_extension("jsonl.new");
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&scratch)?
        .write_all(rest.as_bytes())?;
    std::fs::rename(scratch, path)
}

/// Add `entry` to the record at `path`, creating it for its owner alone,
/// after forgetting what is older than `keep` seconds.
pub fn append(path: &Path, entry: &Entry, keep: u64) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    expire(path, entry.time, keep)?;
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
            graph: ("c1".into(), "Tidy".into()),
            ..Entry::default()
        };
        append(&path, &entry, DEFAULT_KEEP_SECS).unwrap();
        append(
            &path,
            &Entry {
                outcome: Outcome::FocusLost,
                ..entry.clone()
            },
            DEFAULT_KEEP_SECS,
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

    #[test]
    fn an_append_forgets_dictations_older_than_the_keep_period() {
        let dir = std::env::temp_dir().join(format!("myna-expire-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("history.jsonl");
        let day = 24 * 3600;
        let now = 100 * day;
        let at = |days_ago: u64, heard: &str| Entry {
            time: now - days_ago * day,
            heard: heard.into(),
            ..Entry::default()
        };
        for entry in [at(31, "old"), at(29, "recent"), at(30, "edge")] {
            append(&path, &entry, keep(30, "days")).unwrap();
        }
        // Not parseable here, so of unknown age and kept.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{text}{{\"newer\":true}}\n")).unwrap();
        append(&path, &at(0, "now"), keep(30, "days")).unwrap();
        let heard: Vec<String> = read(&path).into_iter().map(|e| e.heard).collect();
        assert_eq!(heard, ["now", "edge", "recent"]);
        assert!(std::fs::read_to_string(&path).unwrap().contains("newer"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A keep time is its count in its unit; months and years are fixed
    /// lengths, and nonsense reads as days.
    #[test]
    fn a_keep_time_counts_its_unit() {
        assert_eq!(keep(30, "days"), DEFAULT_KEEP_SECS);
        assert_eq!(keep(90, "minutes"), 90 * 60);
        assert_eq!(keep(2, "weeks"), 14 * DAY);
        assert_eq!(keep(1, "months"), 30 * DAY);
        assert_eq!(keep(1, "years"), 365 * DAY);
        assert_eq!(keep(3, "fortnights"), 3 * DAY);
        assert_eq!(keep(0, "days"), DAY);
    }
}
