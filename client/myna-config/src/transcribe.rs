//! Transcribing a file: what Settings decides before and after the daemon
//! runs it (the decoding and the bus are in `transcribe_ui`). Settings is
//! not confined, so it reads and decodes the file; the daemon only ever
//! sees 16 kHz mono S16LE PCM on a pipe.

use std::collections::HashMap;
use std::path::PathBuf;

use gettextrs::gettext;
use myna_core::diarization::SpeakerTranscript;
use myna_graphs::graphs::{self, Graphs, Kind};
use serde::Deserialize;

/// Bytes per second of what the daemon is given.
pub const PCM_BYTES_PER_SECOND: f64 = 32_000.0;

/// Whether a file of this content type is offered to the speech model.
pub fn accepts(content_type: &str) -> bool {
    content_type.starts_with("audio/")
        || content_type.starts_with("video/")
        || matches!(
            content_type,
            "application/ogg" | "application/x-matroska" | "application/vnd.rn-realmedia"
        )
}

/// The setup a file runs through: the first Files setup, else the plain
/// `just-my-words` preset (never an active dictation setup like Translate),
/// else the active setup. None when there is neither.
pub fn setup_for(graphs: &Graphs) -> Option<&graphs::Graph> {
    graphs
        .graphs
        .iter()
        .find(|graph| graph.kind == Kind::File)
        .or_else(|| graphs.graph(graphs::DEFAULT_PRESET))
        .or_else(|| graphs.active())
}

/// The name of the text a file's transcript is saved under, in the output
/// folder: the file's own name with `.txt`, numbered while `taken`.
pub fn text_name(file_name: &str, taken: impl Fn(&str) -> bool) -> String {
    let stem = file_name
        .rsplit_once('.')
        .map_or(file_name, |(stem, _)| stem);
    let mut stem: String = stem
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem_trimmed = stem.trim_start_matches('.').trim().to_owned();
    stem = if stem_trimmed.is_empty() {
        "Transcript".to_owned()
    } else {
        stem_trimmed
    };
    // Room for " 99.txt" under the 255-byte name limit.
    while stem.len() > 240 {
        stem.pop();
    }
    let first = format!("{stem}.txt");
    if !taken(&first) {
        return first;
    }
    #[expect(
        clippy::expect_used,
        reason = "unbounded (2..) iterator searches for an unused filename suffix"
    )]
    #[expect(
        clippy::maybe_infinite_iter,
        reason = "finite set of taken filenames guarantees termination"
    )]
    (2..)
        .map(|n| format!("{stem} {n}.txt"))
        .find(|name| !taken(name))
        .expect("an unused number")
}

/// The duration in seconds `gst-discoverer-1.0` reports, as
/// `Duration: 0:01:02.500000000`.
pub fn parse_duration(discoverer: &str) -> Option<f64> {
    let line = discoverer
        .lines()
        .find_map(|l| l.trim().strip_prefix("Duration:"))?;
    let mut seconds = 0.0;
    for part in line.trim().split(':') {
        seconds = seconds * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    (seconds > 0.0).then_some(seconds)
}

/// How much of the file has gone to the daemon, 0 to 1.
pub fn fraction(bytes: u64, seconds: f64) -> f64 {
    if seconds <= 0.0 {
        return 0.0;
    }
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "byte count to f64 progress fraction"
    )]
    let ratio = bytes as f64 / (seconds * PCM_BYTES_PER_SECOND);
    ratio.clamp(0.0, 1.0)
}

/// `m:ss` or `h:mm:ss` of `seconds`.
pub fn clock(seconds: f64) -> String {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "non-negative seconds to whole u64 for clock"
    )]
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// How the daemon says a file ended (`FileResult`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct FileResult {
    pub name: String,
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    /// The files written in the output folder; an older daemon does not
    /// say, and its success is its one text file.
    #[serde(default)]
    pub saved: Option<Vec<String>>,
    /// Whether the text is on the clipboard.
    #[serde(default)]
    pub copied: bool,
    /// Structured speaker turns when diarization found >= 2 speakers.
    #[serde(default)]
    pub speakers: Option<SpeakerTranscript>,
}

/// Outcome of renaming a speaker in a finished file transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameOutcome {
    /// All saved files (if any) were rewritten with the new rendered text.
    Applied { rendered: String },
    /// At least one saved file was modified externally since Myna wrote it, so
    /// it was not overwritten. `rendered` is still returned for the clipboard.
    EditedExternally {
        rendered: String,
        skipped_paths: Vec<PathBuf>,
    },
    /// Writing a saved file failed with an I/O error.
    WriteError { rendered: String, message: String },
}

/// Session-only state for instant speaker renaming in Settings' Transcribe
/// result dialog. Nothing is persisted across sessions.
#[derive(Clone, Debug)]
pub struct SpeakerRenameState {
    transcript: SpeakerTranscript,
    files: Vec<PathBuf>,
    names: HashMap<u32, String>,
    /// Exact text Myna last wrote to disk, used to detect external edits so we
    /// never clobber a user's manual changes.
    last_written: String,
}

impl SpeakerRenameState {
    pub fn new(transcript: SpeakerTranscript, files: Vec<String>) -> Self {
        let initial = transcript.render(&HashMap::new());
        Self {
            transcript,
            files: files.into_iter().map(PathBuf::from).collect(),
            names: HashMap::new(),
            last_written: initial,
        }
    }

    pub fn transcript(&self) -> &SpeakerTranscript {
        &self.transcript
    }

    /// Rename 1-based `speaker_id` to `new_name` (empty/whitespace reverts to
    /// `"Speaker N"`), rewrite unmodified saved `.txt` files immediately, and
    /// return the rendered transcript for clipboard update.
    pub fn apply_rename(&mut self, speaker_id: u32, new_name: String) -> RenameOutcome {
        if new_name.trim().is_empty() {
            self.names.remove(&speaker_id);
        } else {
            self.names.insert(speaker_id, new_name);
        }
        let rendered = self.transcript.render(&self.names);
        let mut skipped = Vec::new();
        let mut wrote_any = false;

        for path in &self.files {
            match std::fs::read_to_string(path) {
                Ok(current) => {
                    if current.trim_end_matches('\n') != self.last_written.trim_end_matches('\n') {
                        skipped.push(path.clone());
                        continue;
                    }
                }
                Err(e) => {
                    return RenameOutcome::WriteError {
                        rendered,
                        message: format!("{}: {e}", path.display()),
                    };
                }
            }
            let to_write = format!("{rendered}\n");
            if let Err(e) = std::fs::write(path, to_write) {
                return RenameOutcome::WriteError {
                    rendered,
                    message: format!("{}: {e}", path.display()),
                };
            }
            wrote_any = true;
        }
        if wrote_any {
            self.last_written.clone_from(&rendered);
        }
        if !skipped.is_empty() {
            return RenameOutcome::EditedExternally {
                rendered,
                skipped_paths: skipped,
            };
        }
        RenameOutcome::Applied { rendered }
    }
}

/// `path` from the home folder when it is in it.
fn shown(path: &str) -> String {
    let home = gtk4::glib::home_dir();
    std::path::Path::new(path)
        .strip_prefix(&home)
        .map_or_else(|_| path.to_owned(), |p| p.to_string_lossy().into_owned())
}

impl FileResult {
    /// The files the transcript was written to.
    pub fn files(&self) -> Vec<String> {
        match &self.saved {
            Some(saved) => saved.clone(),
            None if self.ok => vec![self.name.clone()],
            None => Vec::new(),
        }
    }

    /// What happened to the text, in a line: where it went, then what
    /// failed. A failure leads, so that a copy that fell back to a file
    /// reads "Not copied: ... Saved to ...".
    pub fn said(&self) -> String {
        let files = self.files();
        let place = match files.as_slice() {
            [] => String::new(),
            [one] => shown(one),
            many @ [first, ..] => format!(
                "{} ({})",
                shown(first.rsplit_once('/').map_or("", |(dir, _)| dir)),
                many.iter()
                    .map(|f| f.rsplit_once('/').map_or(f.as_str(), |(_, name)| name))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let went = match (self.ok && self.copied, files.is_empty()) {
            (true, true) => gettext("Copied to the clipboard"),
            (true, false) => gettext("Copied to the clipboard and saved to {path}"),
            (false, false) => gettext("Saved to {path}"),
            (false, true) => {
                if self.message.is_empty() {
                    gettext("Nothing was saved.")
                } else {
                    return self.message.clone();
                }
            }
        }
        .replace("{path}", &place);
        match (self.message.is_empty(), self.ok) {
            (false, true) => format!("{}. {went}", self.message.trim_end_matches('.')),
            _ => went,
        }
    }
}

/// `result` with the daemon's portal path `grant` named by the file's real
/// `path`, which is what the person knows it by.
pub fn at_path(mut result: FileResult, grant: &str, path: &str) -> FileResult {
    let named = |s: &mut String| {
        if s == grant {
            path.clone_into(s);
        }
    };
    named(&mut result.name);
    if let Some(saved) = result.saved.as_mut() {
        saved.iter_mut().for_each(named);
    }
    result
}

/// The result the property holds for `name`, if it is that file's.
pub fn result_for(json: &str, name: &str) -> Option<FileResult> {
    serde_json::from_str::<FileResult>(json)
        .ok()
        .filter(|result| result.name == name)
}

/// The `FileResult` a `PropertiesChanged` signal carries, if it does. Only
/// what the daemon publishes after a job was handed over is a result of
/// that job: the property still holds the last job's until then.
pub fn published_result(params: &gtk4::glib::Variant) -> Option<String> {
    let (_, changed, _): (String, HashMap<String, gtk4::glib::Variant>, Vec<String>) =
        params.get()?;
    changed.get("FileResult")?.str().map(str::to_owned)
}

/// Whether the daemon refused the file because snapd's connect had just
/// rebuilt its mounts; true for a couple of seconds after a grant.
pub fn is_late_connect(result: &FileResult) -> bool {
    !result.ok
        && result
            .message
            .contains("a model was connected after Dictation started")
}

/// What the daemon's refusal of `TranscribeFile` tells the user.
pub fn refusal(error: &str) -> &'static str {
    if error.contains("busy") {
        "Myna is busy with another dictation or file. Try again in a moment."
    } else if error.contains("ServiceUnknown") || error.contains("NameHasNoOwner") {
        "Myna is not running. Start dictation once, then try again."
    } else if error.contains("UnknownMethod") || error.contains("NotSupported") {
        "This version of Myna cannot transcribe files yet. Update the Myna snap."
    } else {
        "Myna could not start the transcription."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::graphs::Graph;

    #[test]
    fn audio_and_video_are_accepted_and_nothing_else() {
        for ok in ["audio/mpeg", "audio/x-wav", "video/mp4", "application/ogg"] {
            assert!(accepts(ok), "{ok}");
        }
        for no in [
            "text/plain",
            "image/png",
            "application/pdf",
            "inode/directory",
        ] {
            assert!(!accepts(no), "{no}");
        }
    }

    #[test]
    fn a_file_runs_through_the_files_setup_else_the_one_in_use() {
        let mut graphs = Graphs::shipped();
        let active = graphs.active().map(|g| g.id.clone());
        assert_eq!(setup_for(&graphs).map(|g| g.id.clone()), active);
        let mut files = Graph::new("files", "Files", Vec::new());
        files.kind = Kind::File;
        graphs.graphs.push(files);
        assert_eq!(setup_for(&graphs).map(|g| g.id.as_str()), Some("files"));
        assert!(setup_for(&Graphs::default()).is_none());
    }

    #[test]
    fn the_text_is_named_after_the_file_and_never_overwrites() {
        let none = |_: &str| false;
        assert_eq!(text_name("Interview.mp3", none), "Interview.txt");
        assert_eq!(text_name("a.b.c.wav", none), "a.b.c.txt");
        assert_eq!(text_name(".hidden.ogg", none), "hidden.txt");
        assert_eq!(text_name("noext", none), "noext.txt");
        assert_eq!(text_name("...", none), "Transcript.txt");
        let taken = |n: &str| n == "x.txt" || n == "x 2.txt";
        assert_eq!(text_name("x.mp4", taken), "x 3.txt");
        for name in [
            text_name("a/b.mp3", none),
            text_name(&"é".repeat(300), none),
            text_name("tab\there.mp3", none),
        ] {
            assert!(
                !name.contains('/') && !name.starts_with('.') && name.len() <= 255,
                "{name:?}"
            );
        }
    }

    #[test]
    fn the_discoverers_duration_reads_as_seconds() {
        let out = "Properties:\n  Duration: 0:01:02.500000000\n  Seekable: yes\n";
        assert_eq!(parse_duration(out), Some(62.5));
        assert_eq!(parse_duration("  Duration: 1:00:00.0"), Some(3600.0));
        assert_eq!(parse_duration("Duration: 0:00:00.000000000"), None);
        assert_eq!(parse_duration("nothing"), None);
    }

    #[test]
    fn progress_follows_the_bytes_sent_and_stays_in_range() {
        assert_eq!(fraction(0, 10.0), 0.0);
        assert_eq!(fraction(160_000, 10.0), 0.5);
        assert_eq!(fraction(10_000_000, 10.0), 1.0);
        assert_eq!(fraction(5, 0.0), 0.0);
        assert_eq!(clock(62.4), "1:02");
        assert_eq!(clock(3725.0), "1:02:05");
    }

    #[test]
    fn only_this_files_result_counts() {
        let json = r#"{"name":"a.txt","ok":true,"message":""}"#;
        assert!(result_for(json, "a.txt").unwrap().ok);
        assert_eq!(result_for(json, "b.txt"), None);
        assert_eq!(result_for("", "a.txt"), None);
        assert!(refusal("GDBus.Error:...Failed: busy: dictation is recording").contains("busy"));
        assert!(refusal("...UnknownMethod...").contains("snap"));
    }

    fn result(ok: bool, message: &str, saved: Option<&[&str]>, copied: bool) -> FileResult {
        FileResult {
            name: "a.txt".into(),
            ok,
            message: message.into(),
            saved: saved.map(|s| s.iter().map(|f| (*f).to_owned()).collect()),
            copied,
            speakers: None,
        }
    }

    #[test]
    fn the_result_says_where_the_text_went_for_every_mix() {
        let h = |name: &str| format!("{}/Documents/Myna/{name}", gtk4::glib::home_dir().display());
        let said = |ok, message, saved: Option<&[String]>, copied| {
            let saved: Option<Vec<&str>> = saved.map(|s| s.iter().map(String::as_str).collect());
            result(ok, message, saved.as_deref(), copied).said()
        };
        assert_eq!(
            said(true, "", Some(&[h("a.txt")]), false),
            "Saved to Documents/Myna/a.txt"
        );
        assert_eq!(said(true, "", Some(&[]), true), "Copied to the clipboard");
        assert_eq!(
            said(true, "", Some(&[h("notes.md")]), true),
            "Copied to the clipboard and saved to Documents/Myna/notes.md"
        );
        assert_eq!(
            said(true, "", Some(&[h("a.txt"), h("b.md")]), false),
            "Saved to Documents/Myna (a.txt, b.md)"
        );
        assert_eq!(
            said(
                true,
                "Not copied: Myna cannot reach the clipboard",
                Some(&[h("a.txt")]),
                false
            ),
            "Not copied: Myna cannot reach the clipboard. Saved to Documents/Myna/a.txt"
        );
        assert_eq!(
            said(false, "No speech found", Some(&[]), false),
            "No speech found"
        );
        assert_eq!(said(false, "", Some(&[]), false), "Nothing was saved.");
    }

    #[test]
    fn an_older_daemon_that_only_says_ok_saved_its_one_text_file() {
        let json = r#"{"name":"a.txt","ok":true,"message":""}"#;
        let old = result_for(json, "a.txt").unwrap();
        assert_eq!(old.files(), ["a.txt"]);
        assert_eq!(old.said(), "Saved to a.txt");
        let json = r#"{"name":"a.txt","ok":false,"message":"nope"}"#;
        assert_eq!(result_for(json, "a.txt").unwrap().said(), "nope");
    }

    #[test]
    fn only_a_published_change_carries_a_result() {
        use gtk4::glib::prelude::ToVariant;
        let json = r#"{"name":"a.txt","ok":false,"message":"nope"}"#;
        let changed: HashMap<String, gtk4::glib::Variant> =
            [("FileResult".to_owned(), json.to_variant())].into();
        let params = (
            "com.canonical.Myna.Dictation",
            changed,
            Vec::<String>::new(),
        )
            .to_variant();
        assert_eq!(published_result(&params).as_deref(), Some(json));
        let other: HashMap<String, gtk4::glib::Variant> =
            [("Activity".to_owned(), "x".to_variant())].into();
        let params = ("com.canonical.Myna.Dictation", other, Vec::<String>::new()).to_variant();
        assert_eq!(published_result(&params), None);
    }

    #[test]
    fn a_model_connected_after_start_is_a_gap_worth_retrying() {
        let late = |message: &str, ok| FileResult {
            name: "a.txt".into(),
            ok,
            message: message.into(),
            saved: None,
            copied: false,
            speakers: None,
        };
        assert!(is_late_connect(&late(
            "a model was connected after Dictation started",
            false
        )));
        assert!(!is_late_connect(&late("Myna is not allowed", false)));
        assert!(!is_late_connect(&late(
            "a model was connected after Dictation started",
            true
        )));
    }

    #[test]
    fn speaker_rename_rewrites_file_reverts_empty_allows_shared_and_protects_external_edits() {
        use myna_core::diarization::{SpeakerSummary, TranscriptParagraph};

        let dir = std::env::temp_dir().join(format!("myna-rename-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("interview.txt");

        let transcript = SpeakerTranscript {
            speakers: vec![
                SpeakerSummary {
                    id: 1,
                    default_label: "Speaker 1".into(),
                    sample: "Hello there.".into(),
                },
                SpeakerSummary {
                    id: 2,
                    default_label: "Speaker 2".into(),
                    sample: "Hi back.".into(),
                },
            ],
            paragraphs: vec![
                TranscriptParagraph {
                    speaker: 1,
                    text: "Hello there.".into(),
                },
                TranscriptParagraph {
                    speaker: 2,
                    text: "Hi back.".into(),
                },
            ],
        };
        let initial = transcript.render(&HashMap::new());
        std::fs::write(&file, format!("{initial}\n")).unwrap();

        let mut state = SpeakerRenameState::new(transcript, vec![file.to_string_lossy().into()]);

        // Instant apply rewrites .txt.
        let out = state.apply_rename(2, "Alice".into());
        assert_eq!(
            out,
            RenameOutcome::Applied {
                rendered: "Speaker 1: Hello there.\n\nAlice: Hi back.".into(),
            }
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "Speaker 1: Hello there.\n\nAlice: Hi back.\n"
        );

        // Two speakers may share a name.
        let out = state.apply_rename(1, "Alice".into());
        assert_eq!(
            out,
            RenameOutcome::Applied {
                rendered: "Alice: Hello there.\n\nAlice: Hi back.".into(),
            }
        );

        // Empty name reverts to "Speaker N".
        let out = state.apply_rename(1, "   ".into());
        assert_eq!(
            out,
            RenameOutcome::Applied {
                rendered: "Speaker 1: Hello there.\n\nAlice: Hi back.".into(),
            }
        );

        // External edit is never overwritten.
        std::fs::write(&file, "User manually edited this file.\n").unwrap();
        let out = state.apply_rename(2, "Bob".into());
        assert!(matches!(out, RenameOutcome::EditedExternally { .. }));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "User manually edited this file.\n"
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
