//! The record of past dictations: one JSON line per dictation, as
//! heard and as typed, beside the settings store and readable by its owner
//! alone. The daemon appends while `processing-history` is on, and each
//! append forgets what is older than the user keeps it for ([`keep`]).
//! What the microphone heard is kept beside it, one WAV file per dictation
//! in [`audio_dir`], and goes with its line.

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
    /// What each step did to the whole dictation, in the order of the chain.
    pub steps: Vec<Step>,
    /// The language the steps ran on: what the speech model heard, else the
    /// spoken-language setting. Empty when neither said, and in older records.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    pub outcome: Outcome,
    /// Whether each output that is not typing took the text; empty when
    /// the setup has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<Delivered>,
    /// The speech model's snap that heard it; empty in older records.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// The engine the setup asked that model for; empty for its default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub engine: String,
    /// The recording's file name in [`audio_dir`]; empty when there is none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub audio: String,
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
    /// Why its answer was not used, on at least one piece; none when it was
    /// used on every piece.
    pub skipped: Option<String>,
    /// The text the step was given and the text it passed on, so the record
    /// can show what the step changed. Empty in older records.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// The answers that were not used, showing why.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rejected: String,
    /// How many pieces of the dictation it ran on, and on how many its
    /// answer was used. No pieces: a record kept one step per piece.
    #[serde(default)]
    pub pieces: u32,
    #[serde(default)]
    pub used: u32,
    /// Spoken command phrases that fired on the used pieces of this step, in
    /// order. Empty when none fired or in older records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fired: Vec<String>,
}

impl Step {
    /// Take in what this step did to one more piece of the dictation.
    fn join(&mut self, piece: Self) {
        let (passed, rejected) = match piece.skipped {
            Some(_) => (piece.input.as_str(), piece.output.as_str()),
            None => (piece.output.as_str(), ""),
        };
        myna_core::join::append(&mut self.input, &piece.input);
        myna_core::join::append(&mut self.output, passed);
        myna_core::join::append(&mut self.rejected, rejected);
        self.ms += piece.ms;
        self.pieces += 1;
        self.used += u32::from(piece.skipped.is_none());
        if piece.skipped.is_none() {
            self.fired.extend(piece.fired);
        }
        if self.skipped.is_none() {
            self.skipped = piece.skipped;
        }
    }
}

impl Entry {
    /// Add the steps one piece of the dictation ran: each joins the same
    /// step of the pieces before, a step new to the dictation goes where
    /// the chain runs it.
    pub fn add_piece(&mut self, piece: Vec<Step>) {
        let mut at = 0;
        let mut ran: Vec<(String, String)> = Vec::new();
        for step in piece {
            let key = (step.task.clone(), step.model.clone());
            let nth = ran.iter().filter(|k| **k == key).count();
            ran.push(key);
            let same = self
                .steps
                .iter_mut()
                .enumerate()
                .filter(|(_, s)| s.task == step.task && s.model == step.model)
                .nth(nth);
            if let Some((i, same)) = same {
                same.join(step);
                at = i + 1;
            } else {
                let mut first = Step {
                    task: step.task.clone(),
                    model: step.model.clone(),
                    ..Step::default()
                };
                first.join(step);
                self.steps.insert(at, first);
                at += 1;
            }
        }
    }

    /// A record kept one step per piece, cut where a step runs again.
    fn merge_pieces(&mut self) {
        if self.steps.iter().any(|s| s.pieces > 0) {
            return;
        }
        let mut piece: Vec<Step> = Vec::new();
        for step in std::mem::take(&mut self.steps) {
            if piece
                .iter()
                .any(|s| s.task == step.task && s.model == step.model)
            {
                self.add_piece(std::mem::take(&mut piece));
            }
            piece.push(step);
        }
        self.add_piece(piece);
    }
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
    crate::settings::store_path().map(|store| myna_core::store::history_beside(&store))
}

/// Where the recordings of the record at `path` are kept.
pub fn audio_dir(path: &Path) -> PathBuf {
    path.with_file_name("history-audio")
}

/// The recording of `entry` in the record at `path`, if it names one. A name
/// that is not a plain file name names nothing.
pub fn audio_path(path: &Path, entry: &Entry) -> Option<PathBuf> {
    let name = Path::new(&entry.audio);
    let plain = name.components().count() == 1
        && matches!(
            name.components().next(),
            Some(std::path::Component::Normal(_))
        );
    plain.then(|| audio_dir(path).join(name))
}

/// Save `pcm`, in `format`, as a WAV file for the record at `path`, readable
/// by its owner alone. Returns the name to put in [`Entry::audio`].
pub fn save_audio(
    path: &Path,
    time: u64,
    format: &myna_core::audio::AudioFormat,
    pcm: &[u8],
) -> std::io::Result<String> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = audio_dir(path);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let (mut file, name) = create_wav(&dir, &time.to_string())?;
    file.write_all(&wav_header(*format, pcm.len()))?;
    file.write_all(pcm)?;
    Ok(name)
}

/// Make a new, empty `STEM.wav` in `dir`, numbered when the name is taken,
/// readable by its owner alone; the file and its name.
pub fn create_wav(dir: &Path, stem: &str) -> std::io::Result<(std::fs::File, String)> {
    let mut n = 0u32;
    loop {
        let name = if n == 0 {
            format!("{stem}.wav")
        } else {
            format!("{stem}-{n}.wav")
        };
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dir.join(&name))
        {
            Ok(file) => return Ok((file, name)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// How long [`wav_header`] is.
pub const WAV_HEADER_LEN: usize = 44;

/// The RIFF header of `len` bytes of integer PCM in `format`.
pub fn wav_header(format: myna_core::audio::AudioFormat, len: usize) -> Vec<u8> {
    let len = u32::try_from(len).unwrap_or(u32::MAX - 36);
    let block = u16::from(format.channels) * u16::from(format.sample_width_bytes);
    let mut h = Vec::with_capacity(WAV_HEADER_LEN);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + len).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes());
    h.extend_from_slice(&u16::from(format.channels).to_le_bytes());
    h.extend_from_slice(&format.sample_rate_hz.to_le_bytes());
    h.extend_from_slice(&format.bytes_per_second().to_le_bytes());
    h.extend_from_slice(&block.to_le_bytes());
    h.extend_from_slice(&(u16::from(format.sample_width_bytes) * 8).to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&len.to_le_bytes());
    h
}

/// Drop the lines of the record at `path` older than `keep` seconds before
/// `now`, and their recordings. A line this reader cannot parse is kept: its
/// age is unknown.
fn expire(path: &Path, now: u64, keep: u64) -> std::io::Result<()> {
    #[derive(Deserialize)]
    struct Time {
        time: u64,
        #[serde(default)]
        audio: String,
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    let cutoff = now.saturating_sub(keep);
    let parsed = |line: &str| serde_json::from_str::<Time>(line).ok();
    let current = |line: &&str| parsed(line).is_none_or(|entry| entry.time >= cutoff);
    let kept: Vec<&str> = text.lines().filter(current).collect();
    if kept.len() == text.lines().count() {
        return Ok(());
    }
    for gone in text
        .lines()
        .filter(|line| !current(line))
        .filter_map(parsed)
    {
        let entry = Entry {
            audio: gone.audio,
            ..Entry::default()
        };
        if let Some(audio) = audio_path(path, &entry) {
            drop(std::fs::remove_file(audio));
        }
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
    let text = std::fs::read_to_string(path).ok().unwrap_or_default();
    let entries = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Entry>(line).ok())
        .map(|mut entry| {
            entry.merge_pieces();
            entry
        });
    let mut entries: Vec<Entry> = entries.collect();
    entries.reverse();
    entries
}

/// Forget every entry of the record at `path`, and every recording.
pub fn clear(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(audio_dir(path)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Where [`hold_back`] puts the record: beside it.
fn held_record(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".cleared");
    path.with_file_name(name)
}

fn held_audio(path: &Path) -> PathBuf {
    path.with_file_name("history-audio.cleared")
}

/// Take the record and its recordings out of the record at `path` without
/// destroying them, so that [`put_back`] can return them. A record held back
/// earlier is destroyed.
pub fn hold_back(path: &Path) -> std::io::Result<()> {
    discard_held(path)?;
    match std::fs::rename(audio_dir(path), held_audio(path)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    match std::fs::rename(path, held_record(path)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether [`hold_back`] holds something.
pub fn is_held(path: &Path) -> bool {
    held_record(path).exists() || held_audio(path).exists()
}

/// Return what [`hold_back`] took, in front of anything recorded since.
pub fn put_back(path: &Path) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let held = held_record(path);
    if let Ok(old) = std::fs::read(&held) {
        let new = match std::fs::read(path) {
            Ok(new) => new,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(&old)?;
        file.write_all(&new)?;
        std::fs::remove_file(&held)?;
    }
    let held = held_audio(path);
    if let Ok(files) = std::fs::read_dir(&held) {
        let dir = audio_dir(path);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        for file in files.flatten() {
            let to = dir.join(file.file_name());
            if !to.exists() {
                std::fs::rename(file.path(), to)?;
            }
        }
        std::fs::remove_dir_all(&held)?;
    }
    Ok(())
}

/// Destroy what [`hold_back`] holds.
pub fn discard_held(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(held_audio(path)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    match std::fs::remove_file(held_record(path)) {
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
        drop(std::fs::remove_dir_all(&dir));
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
        assert!(
            text.lines()
                .nth(1)
                .unwrap()
                .contains("\"outcome\":\"focus-lost\"")
        );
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
        assert_eq!(super::read(&path), <[Entry; 0]>::default());
        clear(&path).unwrap();
    }

    #[test]
    fn an_append_forgets_dictations_older_than_the_keep_period() {
        let dir = std::env::temp_dir().join(format!("myna-expire-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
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
        drop(std::fs::remove_dir_all(&dir));
    }

    /// A recording is a WAV file its owner alone reads, named in its line,
    /// and goes when its line expires or the record is cleared.
    #[test]
    fn a_recording_is_a_private_wav_that_goes_with_its_line() {
        use myna_core::audio::AudioFormat;
        let dir = std::env::temp_dir().join(format!("myna-audio-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let path = dir.join("history.jsonl");
        let format = AudioFormat::default();
        let pcm: Vec<u8> = (0..3200u16).flat_map(u16::to_le_bytes).collect();
        let day = 24 * 3600;
        let old = save_audio(&path, day, &format, &pcm).unwrap();
        let again = save_audio(&path, day, &format, &pcm).unwrap();
        assert_ne!(
            old, again,
            "a second recording in the same second keeps the first"
        );
        let wav = std::fs::read(audio_dir(&path).join(&old)).unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 6400);
        assert_eq!(&wav[44..], &pcm[..]);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o077;
        assert_eq!(mode(&audio_dir(&path).join(&old)), 0);
        assert_eq!(mode(&audio_dir(&path)), 0);

        let at = |time: u64, audio: &str| Entry {
            time,
            heard: "hi".into(),
            audio: audio.into(),
            ..Entry::default()
        };
        append(&path, &at(day, &old), keep(1, "days")).unwrap();
        let newer = at(3 * day, &again);
        append(&path, &newer, keep(1, "days")).unwrap();
        assert!(
            !audio_dir(&path).join(&old).exists(),
            "expired with its line"
        );
        assert_eq!(read(&path), std::slice::from_ref(&newer));
        assert_eq!(
            audio_path(&path, &newer),
            Some(audio_dir(&path).join(&again))
        );
        assert!(audio_path(&path, &at(0, "../history.jsonl")).is_none());
        assert!(audio_path(&path, &at(0, "")).is_none());

        clear(&path).unwrap();
        assert!(!audio_dir(&path).exists());
        clear(&path).unwrap();
        drop(std::fs::remove_dir_all(&dir));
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

    fn ran(task: &str, input: &str, output: &str, skipped: Option<&str>) -> Step {
        Step {
            task: task.into(),
            model: format!("m-{task}"),
            ms: 2,
            skipped: skipped.map(Into::into),
            input: input.into(),
            output: output.into(),
            ..Step::default()
        }
    }

    /// A dictation processed in pieces keeps one step per step of its
    /// chain: the text of every piece, the time of every piece, and the
    /// reason a piece's answer was not used.
    #[test]
    fn the_pieces_of_a_dictation_make_one_step_each() {
        let mut entry = Entry::default();
        entry.add_piece(vec![
            ran("text.cleanup", "um one", "One.", None),
            ran("text.numbers", "One.", "1.", None),
        ]);
        entry.add_piece(vec![
            ran("text.cleanup", "two", "Two.", None),
            ran("text.numbers", "Two.", "Too long", Some("TooLong")),
        ]);
        let [cleanup, numbers] = entry.steps.as_slice() else {
            panic!("{:?}", entry.steps);
        };
        assert_eq!(cleanup.task, "text.cleanup");
        assert_eq!(
            (cleanup.input.as_str(), cleanup.output.as_str()),
            ("um one two", "One. Two.")
        );
        assert_eq!((cleanup.ms, cleanup.pieces, cleanup.used), (4, 2, 2));
        assert_eq!(numbers.task, "text.numbers");
        assert_eq!(
            (numbers.input.as_str(), numbers.output.as_str()),
            ("One. Two.", "1. Two."),
            "a piece whose answer was not used passes its text on unchanged"
        );
        assert_eq!(numbers.rejected, "Too long");
        assert_eq!(numbers.skipped.as_deref(), Some("TooLong"));
        assert_eq!((numbers.ms, numbers.pieces, numbers.used), (4, 2, 1));
    }

    /// A step a later piece ran first takes its place in the chain, and a
    /// chain that runs one model twice keeps both.
    #[test]
    fn a_piece_keeps_the_order_of_the_chain() {
        let mut entry = Entry::default();
        entry.add_piece(vec![
            ran("text.cleanup", "a", "A", None),
            ran("text.translate", "A", "B", None),
            ran("text.translate", "B", "C", None),
        ]);
        entry.add_piece(vec![
            ran("text.cleanup", "d", "D", None),
            ran("text.numbers", "D", "D", None),
            ran("text.translate", "D", "E", None),
            ran("text.translate", "E", "F", None),
        ]);
        let tasks: Vec<_> = entry.steps.iter().map(|s| s.task.as_str()).collect();
        assert_eq!(
            tasks,
            [
                "text.cleanup",
                "text.numbers",
                "text.translate",
                "text.translate"
            ]
        );
        assert_eq!(entry.steps[2].output, "B E");
        assert_eq!(entry.steps[3].output, "C F");
    }

    /// A record kept one step per piece before steps were merged reads as
    /// one step per step of its chain.
    #[test]
    fn a_record_of_steps_per_piece_reads_merged() {
        let dir = std::env::temp_dir().join(format!("myna-history-old-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let old = Entry {
            steps: vec![
                ran("text.cleanup", "um one", "One.", None),
                ran("text.numbers", "One.", "Too long", Some("TooLong")),
                ran("text.cleanup", "two", "Two.", None),
                ran("text.numbers", "Two.", "2.", None),
            ],
            ..Entry::default()
        };
        std::fs::write(&path, serde_json::to_string(&old).unwrap() + "\n").unwrap();
        let steps = &read(&path)[0].steps;
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert_eq!(steps[1].input, "One. Two.");
        assert_eq!(steps[1].output, "One. 2.");
        assert_eq!(steps[1].skipped.as_deref(), Some("TooLong"));
        assert_eq!((steps[1].pieces, steps[1].used), (2, 1));
        let merged = Entry {
            steps: steps.clone(),
            ..Entry::default()
        };
        std::fs::write(&path, serde_json::to_string(&merged).unwrap() + "\n").unwrap();
        assert_eq!(
            read(&path)[0].steps,
            *steps,
            "a merged record reads as kept"
        );
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn fired_commands_join_only_from_used_pieces_and_omit_when_empty() {
        let plain = ran("text.punctuation", "Hi.", "Hi.", None);
        let plain_json = serde_json::to_string(&plain).unwrap();
        assert!(!plain_json.contains("fired"), "{plain_json}");

        let mut entry = Entry::default();
        entry.add_piece(vec![Step {
            fired: vec!["new paragraph".into()],
            ..ran("text.punctuation", "Hi, new paragraph.", "Hi\n\n", None)
        }]);
        entry.add_piece(vec![Step {
            fired: vec!["open quote".into()],
            ..ran(
                "text.punctuation",
                "Open quote, bad",
                "Way too long",
                Some("TooLong"),
            )
        }]);
        entry.add_piece(vec![Step {
            fired: vec!["new line".into()],
            ..ran("text.punctuation", "Bye, new line.", "Bye\n", None)
        }]);
        let step = &entry.steps[0];
        assert_eq!(step.fired, ["new paragraph", "new line"]);
        let json = serde_json::to_string(step).unwrap();
        assert!(
            json.contains(r#""fired":["new paragraph","new line"]"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Step>(&json).unwrap(), *step);
    }

    #[test]
    fn a_cleared_record_comes_back_in_front_of_what_was_recorded_since() {
        let dir = std::env::temp_dir().join(format!("myna-history-held-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let path = dir.join("history.jsonl");
        let entry = |heard: &str| Entry {
            heard: heard.into(),
            typed: heard.into(),
            ..Entry::default()
        };
        append(&path, &entry("first"), DEFAULT_KEEP_SECS).unwrap();
        let format = myna_core::audio::AudioFormat::default();
        let name = save_audio(&path, 1, &format, &[0; 4]).unwrap();

        hold_back(&path).unwrap();
        assert_eq!(read(&path).len(), 0);
        assert!(!audio_dir(&path).join(&name).exists());
        assert!(is_held(&path));
        append(&path, &entry("second"), DEFAULT_KEEP_SECS).unwrap();

        put_back(&path).unwrap();
        let heard: Vec<String> = read(&path).into_iter().map(|e| e.heard).collect();
        // The record lists the newest first.
        assert_eq!(heard, ["second", "first"]);
        assert!(audio_dir(&path).join(&name).exists());
        assert!(!is_held(&path));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cleared_record_is_destroyed_when_discarded() {
        let dir = std::env::temp_dir().join(format!("myna-history-gone-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let path = dir.join("history.jsonl");
        append(&path, &Entry::default(), DEFAULT_KEEP_SECS).unwrap();
        let format = myna_core::audio::AudioFormat::default();
        save_audio(&path, 1, &format, &[0; 4]).unwrap();
        hold_back(&path).unwrap();
        discard_held(&path).unwrap();
        assert!(!is_held(&path));
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
