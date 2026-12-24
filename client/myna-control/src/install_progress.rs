//! Where an install stands, from the the runtime change that carries it: one
//! position that never goes back, and whether the store has gone quiet.

use std::time::{Duration, Instant};

use crate::activity::Activity;

/// How long no byte may arrive, while a download is due, before the page
/// says it is waiting for the store. the runtime reports bytes every second or so,
/// even on a slow link; the store was seen to leave a component at 0 bytes
/// for 2.5 minutes (2026-12-12), and a few seconds is its normal start.
pub const STALL: Duration = Duration::from_secs(10);

/// A quiet download is stuck rather than slow after this many [`STALL`]s
/// (two minutes): the store was seen to leave one at 0 bytes for 2.5, and
/// it then went on, so the page says what to check, not that it failed.
pub const STUCK_AFTER: u32 = 12;

/// What an install is doing now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// No download has been planned yet: the prompt, or the runtime preparing.
    #[default]
    Starting,
    /// Bytes are arriving, or are about to.
    Downloading { component: bool },
    /// A download is due and no byte has arrived for [`STALL`].
    Waiting { component: bool },
    /// No byte for [`STUCK_AFTER`] stalls.
    Stuck { component: bool },
    /// the runtime does not answer reads of its changes, so nothing is known: it
    /// is restarting, or gone.
    Silent,
    /// The downloads are done; mounting and hooks remain.
    Finishing,
}

/// The overall position of an install and what it is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Of what the install is expected to download; never decreases.
    pub percent: u8,
    pub phase: Phase,
}

/// Reads an install's changes into [`Progress`] over time.
#[derive(Debug)]
pub struct Tracker {
    expected: u64,
    stall: Duration,
    percent: u8,
    bytes: u64,
    /// Which download is fetching, the component's or not, if any is.
    fetching: Option<bool>,
    moved: Option<Instant>,
    read: Option<Instant>,
    phase: Phase,
}

impl Tracker {
    /// A tracker for an install expected to download `expected` bytes, that
    /// reads a quiet download as waiting after `stall` without a byte.
    pub fn new(expected: u64, stall: Duration) -> Self {
        Self {
            expected,
            stall,
            percent: 0,
            bytes: 0,
            fetching: None,
            moved: None,
            read: None,
            phase: Phase::Starting,
        }
    }

    /// A read of the change failed at `now`: after a stall of failed reads
    /// the runtime is silent, and the page must not go on showing a download as
    /// moving. The position holds.
    pub fn unreadable(&mut self, now: Instant) -> Progress {
        let read = *self.read.get_or_insert(now);
        if now.saturating_duration_since(read) >= self.stall {
            self.phase = Phase::Silent;
        }
        Progress {
            percent: self.percent,
            phase: self.phase,
        }
    }

    /// Fold in one read of the change, taken at `now`.
    pub fn observe(&mut self, change: &Activity, now: Instant) -> Progress {
        let downloads = change.downloads();
        // A download that has just started has not been quiet yet, however
        // long ago the one before it sent its last byte.
        let fetching = downloads.fetching.then_some(downloads.fetching_component);
        let moved = match self.moved {
            Some(moved) if downloads.done == self.bytes && fetching == self.fetching => moved,
            _ => now,
        };
        self.moved = Some(moved);
        self.fetching = fetching;
        self.bytes = downloads.done;
        let percent = u128::from(downloads.done) * 100
            / u128::from(downloads.total.max(self.expected).max(1));
        self.percent = self
            .percent
            .max(u8::try_from(percent.min(100)).unwrap_or(100));
        self.read = Some(now);
        let component = downloads.fetching_component;
        let quiet = now.saturating_duration_since(moved);
        let phase = match (downloads.any, downloads.fetching) {
            (false, _) => Phase::Starting,
            (true, true) if quiet >= self.stall * STUCK_AFTER => Phase::Stuck { component },
            (true, true) if quiet >= self.stall => Phase::Waiting { component },
            (true, true) => Phase::Downloading { component },
            (true, false) => Phase::Finishing,
        };
        self.phase = phase;
        Progress {
            percent: self.percent,
            phase,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::snap::changes::parse_change;

    const SNAP: u64 = 46_194_688;
    const MODEL: u64 = 729_399_296;
    const EXPECTED: u64 = 775_593_984;

    fn change(provider: (&str, u64), model: Option<(&str, u64, u64)>) -> Activity {
        let task = |kind: &str, status: &str, done: u64, total: u64| {
            serde_json::json!({"kind": kind, "status": status,
                "progress": {"label": "", "done": done, "total": total}})
        };
        let mut tasks = vec![task("download-snap", provider.0, provider.1, SNAP)];
        if let Some((status, done, total)) = model {
            tasks.push(task("download-component", status, done, total));
        }
        parse_change(
            serde_json::json!({"id": "1", "kind": "install-snap", "ready": false,
            "status": "Doing", "summary": "Install", "tasks": tasks}),
        )
        .unwrap()
    }

    fn tracker() -> (Tracker, Instant) {
        (Tracker::new(EXPECTED, STALL), Instant::now())
    }

    #[test]
    fn a_quiet_component_waits_for_the_store_only_after_the_stall() {
        let (mut tracker, start) = tracker();
        let quiet = change(("Done", SNAP), Some(("Doing", 1, 1)));
        let first = tracker.observe(&quiet, start);
        assert_eq!(first.phase, Phase::Downloading { component: true });
        let soon = tracker.observe(
            &quiet,
            (start + STALL).checked_sub(Duration::from_secs(1)).unwrap(),
        );
        assert_eq!(soon.phase, Phase::Downloading { component: true });
        let late = tracker.observe(&quiet, start + STALL);
        assert_eq!(late.phase, Phase::Waiting { component: true });
        assert_eq!(late.percent, first.percent);
    }

    /// The store has not been quiet about the model the moment its download
    /// starts, though the snap's last byte came a while before.
    #[test]
    fn a_component_that_just_started_after_the_snap_is_not_yet_waiting() {
        let (mut tracker, start) = tracker();
        tracker.observe(&change(("Doing", SNAP / 2), None), start);
        tracker.observe(&change(("Done", SNAP), None), start);
        let later = start + STALL * 3 / 4;
        let quiet = change(("Done", SNAP), Some(("Doing", 1, 1)));
        assert_eq!(
            tracker.observe(&quiet, later).phase,
            Phase::Downloading { component: true }
        );
        assert_eq!(
            tracker.observe(&quiet, later + STALL * 3 / 4).phase,
            Phase::Downloading { component: true }
        );
        assert_eq!(
            tracker.observe(&quiet, later + STALL).phase,
            Phase::Waiting { component: true }
        );
    }

    #[test]
    fn the_percent_is_the_share_of_what_the_install_is_expected_to_download() {
        let (mut tracker, start) = tracker();
        let at = |bytes: u64| change(("Done", SNAP), Some(("Doing", bytes - SNAP, MODEL)));
        assert_eq!(tracker.observe(&at(EXPECTED / 2), start).percent, 50);
        assert_eq!(
            tracker.observe(&at(EXPECTED / 4), start).percent,
            50,
            "never falls"
        );
        assert_eq!(tracker.observe(&at(EXPECTED / 4 * 3), start).percent, 75);
    }

    #[test]
    fn a_download_bigger_than_expected_is_measured_against_its_own_size() {
        let (mut tracker, start) = tracker();
        let big = change(("Done", SNAP), Some(("Doing", 3 * EXPECTED, 4 * EXPECTED)));
        let (done, total) = (SNAP + 3 * EXPECTED, SNAP + 4 * EXPECTED);
        assert_eq!(
            u64::from(tracker.observe(&big, start).percent),
            done * 100 / total
        );
    }

    #[test]
    fn a_byte_ends_the_wait() {
        let (mut tracker, start) = tracker();
        let quiet = change(("Done", SNAP), Some(("Doing", 1, 1)));
        tracker.observe(&quiet, start);
        let late = start + STALL * 3;
        assert!(matches!(
            tracker.observe(&quiet, late).phase,
            Phase::Waiting { .. }
        ));
        let moving = change(("Done", SNAP), Some(("Doing", 1_000_000, MODEL)));
        assert_eq!(
            tracker.observe(&moving, late).phase,
            Phase::Downloading { component: true }
        );
    }

    #[test]
    fn the_position_holds_across_the_gap_between_downloads_and_never_falls() {
        let (mut tracker, start) = tracker();
        let mut last = 0;
        for (index, frame) in [
            change(("Doing", SNAP / 2), None),
            change(("Done", SNAP), None),
            change(("Done", SNAP), Some(("Do", 1, 1))),
            change(("Done", SNAP), Some(("Doing", MODEL / 2, MODEL))),
            change(("Done", SNAP), Some(("Done", MODEL, MODEL))),
        ]
        .iter()
        .enumerate()
        {
            let progress = tracker.observe(
                frame,
                start + Duration::from_secs(u64::try_from(index).unwrap()),
            );
            assert!(progress.percent >= last, "{index}");
            last = progress.percent;
        }
        assert_eq!(last, 100);
    }

    #[test]
    fn a_change_with_no_download_yet_is_starting() {
        let (mut tracker, start) = tracker();
        let change = parse_change(serde_json::json!({"id": "1", "kind": "install-snap",
            "ready": false, "status": "Do", "summary": "Install", "tasks": []}))
        .unwrap();
        assert_eq!(tracker.observe(&change, start), Progress::default());
    }

    #[test]
    fn a_download_quiet_for_two_minutes_is_stuck_not_failed() {
        let (mut tracker, start) = tracker();
        let quiet = change(("Done", SNAP), Some(("Doing", 1, 1)));
        tracker.observe(&quiet, start);
        let before = tracker.observe(
            &quiet,
            (start + STALL * STUCK_AFTER)
                .checked_sub(Duration::from_secs(1))
                .unwrap(),
        );
        assert_eq!(before.phase, Phase::Waiting { component: true });
        let after = tracker.observe(&quiet, start + STALL * STUCK_AFTER);
        assert_eq!(after.phase, Phase::Stuck { component: true });
        assert_eq!(after.percent, before.percent);
    }

    #[test]
    fn unreadable_reads_hold_the_position_and_turn_silent_after_a_stall() {
        let (mut tracker, start) = tracker();
        let moving = change(("Done", SNAP), Some(("Doing", MODEL / 2, MODEL)));
        let seen = tracker.observe(&moving, start);
        let soon = tracker.unreadable((start + STALL).checked_sub(Duration::from_secs(1)).unwrap());
        assert_eq!(soon, seen);
        let late = tracker.unreadable(start + STALL);
        assert_eq!(late.phase, Phase::Silent);
        assert_eq!(late.percent, seen.percent);
        let back = change(
            ("Done", SNAP),
            Some(("Doing", MODEL / 2 + 1_000_000, MODEL)),
        );
        let resumed = tracker.observe(&back, start + STALL * 2);
        assert_eq!(resumed.phase, Phase::Downloading { component: true });
    }

    #[test]
    fn bytes_after_a_long_gap_between_reads_are_not_a_stall() {
        // A suspended laptop reads nothing for an hour; the first read after
        // it finds more bytes and must not call the download stuck.
        let (mut tracker, start) = tracker();
        let before = change(("Done", SNAP), Some(("Doing", MODEL / 4, MODEL)));
        tracker.observe(&before, start);
        let after = change(("Done", SNAP), Some(("Doing", MODEL / 2, MODEL)));
        let resumed = tracker.observe(&after, start + Duration::from_secs(3600));
        assert_eq!(resumed.phase, Phase::Downloading { component: true });
    }
}
