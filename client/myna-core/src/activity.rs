//! What a long phase of a dictation is doing, as the daemon publishes it
//! and every surface reads it: the `Activity` and `Announcement`
//! properties. Content-free by contract: a phase is named by its step or
//! output, never by dictated text.

use serde::{Deserialize, Serialize};

/// When a phase starts to show and be said, and how often it is said
/// again; the defaults are data (`data/activity.json`).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Timing {
    /// A phase shorter than this is neither shown nor said.
    pub show_after_s: u64,
    /// The gap between two repeats while nothing changes.
    pub repeat_every_s: u64,
    /// The least gap between two announcements of any kind, so a status
    /// that flickers is said once it has settled.
    pub min_gap_s: u64,
}

impl Default for Timing {
    fn default() -> Self {
        serde_json::from_str(include_str!("../data/activity.json")).expect("data/activity.json")
    }
}

/// What the daemon is doing.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Listening,
    Transcribing,
    /// A step of the setup is running.
    Step,
    /// An output is taking the text.
    Delivering,
}

/// The `Activity` property, as JSON; empty when nothing is going on.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Activity {
    pub kind: Kind,
    /// The phase in words, already translated: "Ask AI", "Transcribing".
    pub text: String,
    /// What the step says it is doing, if it says.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    /// When the phase began, in milliseconds since the epoch: a reader
    /// counts the elapsed time on its own clock, so nothing is published
    /// once a second.
    pub since_ms: i64,
    /// The phase is shown from this many seconds on.
    pub show_after_s: u64,
    /// The dictation shortcut, or `SkipStep`, ends the wait.
    #[serde(default)]
    pub skippable: bool,
    /// A file job, whose own window speaks for it.
    #[serde(default)]
    pub file: bool,
}

impl Activity {
    pub fn parse(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }

    pub fn elapsed_s(&self, now_ms: i64) -> u64 {
        u64::try_from(now_ms.saturating_sub(self.since_ms) / 1000).unwrap_or(0)
    }

    /// Whether the phase has run long enough to be shown.
    pub fn shown(&self, now_ms: i64) -> bool {
        self.kind != Kind::Listening && self.elapsed_s(now_ms) >= self.show_after_s
    }

    /// The line a surface draws: the phase, what it says it is doing, how
    /// far it is and how long it has taken.
    pub fn line(&self, now_ms: i64) -> String {
        let mut parts = vec![self.text.clone()];
        if !self.status.is_empty() {
            parts.push(self.status.clone());
        }
        if let Some(percent) = self.percent {
            parts.push(format!("{percent}%"));
        }
        parts.push(clock(self.elapsed_s(now_ms)));
        parts.join(" \u{b7} ")
    }
}

/// The `Announcement` property, as JSON: the latest thing a screen reader
/// is to be told. A new `seq` is a new announcement, even of the same text.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Announcement {
    pub seq: u64,
    pub text: String,
    /// Said by the file job's own window, not by the desktop's announcer.
    #[serde(default)]
    pub file: bool,
}

impl Announcement {
    pub fn parse(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

/// `m:ss`, or `h:mm:ss` from an hour.
pub fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The longest a step's own words may be.
pub const STATUS_CHARS: usize = 80;

/// A step's status as it is shown and said: one line, no control
/// characters, not longer than [`STATUS_CHARS`].
pub fn clean_status(status: &str) -> String {
    let one_line: String = status
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut words = one_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((at, _)) = words.char_indices().nth(STATUS_CHARS) {
        words.truncate(at);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(since_ms: i64) -> Activity {
        Activity {
            kind: Kind::Step,
            text: "Ask AI".into(),
            since_ms,
            show_after_s: 5,
            ..Default::default()
        }
    }

    #[test]
    fn the_defaults_are_data_and_sane() {
        let t = Timing::default();
        assert!(t.show_after_s >= 1 && t.show_after_s < t.repeat_every_s);
        assert!(t.min_gap_s >= 1 && t.min_gap_s <= t.repeat_every_s);
    }

    #[test]
    fn a_phase_shows_from_its_threshold_and_listening_never() {
        let a = step(10_000);
        assert!(!a.shown(14_999));
        assert!(a.shown(15_000));
        let listening = Activity {
            kind: Kind::Listening,
            ..a
        };
        assert!(!listening.shown(999_999));
    }

    #[test]
    fn the_line_names_the_phase_its_status_and_how_long() {
        let mut a = step(0);
        assert_eq!(a.line(65_000), "Ask AI \u{b7} 1:05");
        a.status = "Waiting for approval".into();
        a.percent = Some(40);
        assert_eq!(
            a.line(3_725_000),
            "Ask AI \u{b7} Waiting for approval \u{b7} 40% \u{b7} 1:02:05"
        );
    }

    #[test]
    fn a_clock_that_ran_backwards_reads_zero() {
        assert_eq!(step(10_000).elapsed_s(5_000), 0);
    }

    #[test]
    fn a_status_is_one_short_line() {
        assert_eq!(
            clean_status("  Thinking\n\tabout \u{7}it  "),
            "Thinking about it"
        );
        let long = "x".repeat(200);
        assert_eq!(clean_status(&long).chars().count(), STATUS_CHARS);
        assert_eq!(
            clean_status("\u{e9}".repeat(100).as_str()).chars().count(),
            STATUS_CHARS
        );
    }

    #[test]
    fn what_is_published_reads_back_and_an_old_publisher_reads_as_none() {
        let a = step(1);
        let json = serde_json::to_string(&a).unwrap();
        assert_eq!(Activity::parse(&json), Some(a));
        assert_eq!(Activity::parse(""), None);
        assert_eq!(Announcement::parse(""), None);
    }
}
