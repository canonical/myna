//! What a long phase is doing, and when to say so.
//!
//! [`Policy`] is pure: it is told what phase the daemon is in and what time
//! it is, and answers with the sentence a screen reader should hear, if
//! any. One phase is said once it has run past `show_after_s`, repeated
//! every `repeat_every_s` while it goes on, said again when what it reports
//! changes (never closer than `min_gap_s` to the last announcement), and its
//! end is said if the start was. Every surface speaks what the daemon
//! publishes, so the throttle exists once. [`Tracker`] holds the phases the
//! daemon reports and publishes the `Activity` and `Announcement`
//! properties.

use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gettextrs::{gettext, ngettext};
use myna_core::activity::{self, Activity, Announcement, Kind, Tap, Taps, Timing};
use myna_graphs::text_wire::StepProgress;
use tokio::sync::{Notify, mpsc};

/// One phase of a dictation, as it is named to the user.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Phase {
    pub kind: Kind,
    /// The step's or output's name, already translated.
    pub name: String,
    pub status: String,
    pub percent: Option<u8>,
}

pub use crate::{Cancel, Ending, Progress};

#[derive(Debug)]
struct Current {
    phase: Phase,
    since_ms: u64,
    said: bool,
    said_status: String,
    said_at_ms: u64,
}

#[derive(Debug)]
pub struct Policy {
    timing: Timing,
    current: Option<Current>,
    last_ms: Option<u64>,
}

impl Policy {
    pub fn new(timing: Timing) -> Self {
        Self {
            timing,
            current: None,
            last_ms: None,
        }
    }

    /// The daemon is now in `phase`, or in none; `ending` is how the phase
    /// it leaves ended. The same phase with another status is not a new
    /// one. Returns what to say about the phase that ended, if it had been
    /// said.
    pub fn set(&mut self, now_ms: u64, phase: Option<Phase>, ending: Ending) -> Option<String> {
        if let (Some(cur), Some(next)) = (&mut self.current, &phase)
            && cur.phase.kind == next.kind
            && cur.phase.name == next.name
        {
            cur.phase.status.clone_from(&next.status);
            cur.phase.percent = next.percent;
            return None;
        }
        let ended = self.current.take();
        self.current = phase.map(|phase| Current {
            phase,
            since_ms: now_ms,
            said: false,
            said_status: String::new(),
            said_at_ms: 0,
        });
        let ended = ended.filter(|cur| cur.said)?;
        let words = ended_words(&ended.phase, ending)?;
        self.last_ms = Some(now_ms);
        Some(words)
    }

    /// Whether time changes what is said: a phase that is not the listening
    /// one is under way. With none, [`Policy::tick`] has nothing to say.
    pub fn timed(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|cur| cur.phase.kind != Kind::Listening)
    }

    /// Time has passed: what to say now, if anything.
    pub fn tick(&mut self, now_ms: u64) -> Option<String> {
        let timing = self.timing;
        let cur = self.current.as_mut()?;
        if cur.phase.kind == Kind::Listening {
            return None;
        }
        let elapsed = now_ms.saturating_sub(cur.since_ms);
        if elapsed < timing.show_after_s * 1000 {
            return None;
        }
        let gap_ok = self
            .last_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= timing.min_gap_s * 1000);
        if !gap_ok {
            return None;
        }
        let since_said = now_ms.saturating_sub(cur.said_at_ms);
        let words = if !cur.said {
            started_words(&cur.phase)
        } else if cur.phase.status != cur.said_status {
            let changed = changed_words(&cur.phase);
            if changed.is_none() {
                cur.said_status.clone_from(&cur.phase.status);
            }
            changed?
        } else if since_said >= timing.repeat_every_s * 1000 {
            still_words(&cur.phase, elapsed / 1000)
        } else {
            return None;
        };
        cur.said = true;
        cur.said_status.clone_from(&cur.phase.status);
        cur.said_at_ms = now_ms;
        self.last_ms = Some(now_ms);
        Some(words)
    }
}

/// `1 minute 5 seconds`, `40 seconds`, `1 hour 2 minutes`.
pub fn elapsed_words(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let count = |n: u64, words: String| words.replace("{n}", &n.to_string());
    let of = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(count(h, ngettext("{n} hour", "{n} hours", of(h))));
    }
    if m > 0 {
        parts.push(count(m, ngettext("{n} minute", "{n} minutes", of(m))));
    }
    if h == 0 && (s > 0 || m == 0) {
        parts.push(count(s, ngettext("{n} second", "{n} seconds", of(s))));
    }
    parts.join(" ")
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "gettext() returns owned String at every call site"
)]
fn named(template: String, name: &str) -> String {
    template.replace("{name}", name)
}

fn started_words(phase: &Phase) -> String {
    let mut words = match phase.kind {
        Kind::Step => named(gettext("Running {name}"), &phase.name),
        Kind::Delivering => named(gettext("Delivering to {name}"), &phase.name),
        Kind::Transcribing | Kind::Listening => gettext("Transcribing"),
    };
    if !phase.status.is_empty() {
        words = format!("{words}, {}", phase.status);
    }
    let mut how = Vec::new();
    if phase.kind == Kind::Step {
        how.push(gettext("Press Escape to skip it."));
    }
    if matches!(phase.kind, Kind::Step | Kind::Transcribing) {
        how.push(gettext("Press Escape twice to cancel."));
    }
    if !how.is_empty() {
        words = format!("{words}. {}", how.join(" "));
    }
    words
}

/// What the dictation shortcut says while a finished dictation is still
/// being processed: it starts nothing, so it says why.
fn busy_words(phase: &Phase) -> String {
    match phase.kind {
        Kind::Step => format!(
            "{}. {}",
            named(gettext("Still running {name}"), &phase.name),
            gettext("Press Escape to skip it.")
        ),
        Kind::Listening | Kind::Transcribing | Kind::Delivering => {
            named(gettext("Still delivering to {name}"), &phase.name)
        }
    }
}

fn changed_words(phase: &Phase) -> Option<String> {
    (!phase.status.is_empty()).then(|| format!("{}: {}", phase.name, phase.status))
}

fn still_words(phase: &Phase, elapsed_s: u64) -> String {
    let mut words = match phase.kind {
        Kind::Step => named(gettext("Still running {name}"), &phase.name),
        Kind::Delivering => named(gettext("Still delivering to {name}"), &phase.name),
        Kind::Transcribing | Kind::Listening => gettext("Still transcribing"),
    };
    if !phase.status.is_empty() {
        words = format!("{words}, {}", phase.status);
    }
    if let Some(percent) = phase.percent {
        words = format!(
            "{words}, {}",
            gettext("{n} percent").replace("{n}", &percent.to_string())
        );
    }
    format!("{words}, {}", elapsed_words(elapsed_s))
}

fn ended_words(phase: &Phase, ending: Ending) -> Option<String> {
    Some(match (phase.kind, ending) {
        (Kind::Step, Ending::Done) => named(gettext("{name} finished"), &phase.name),
        (Kind::Step, Ending::Failed) => named(gettext("{name} did not finish"), &phase.name),
        (Kind::Step, Ending::Skipped) => named(gettext("{name} skipped"), &phase.name),
        (Kind::Delivering, Ending::Done) => named(gettext("Delivered to {name}"), &phase.name),
        (Kind::Delivering, _) => named(gettext("Could not deliver to {name}"), &phase.name),
        // The session's own end says how it went.
        (Kind::Transcribing, Ending::Done) => gettext("Transcribing finished"),
        (Kind::Transcribing | Kind::Listening, _) => return None,
    })
}

/// What reaches the bus.
#[derive(Debug, PartialEq)]
pub enum Out {
    Activity(String),
    Announcement(String),
}

struct Inner {
    /// Steps the user skipped in this dictation, by name: the rest of the
    /// dictation's pieces do not run them either.
    skipped: std::collections::BTreeSet<String>,
    taps: Taps,
    policy: Policy,
    timing: Timing,
    base: Option<Phase>,
    over: Option<Phase>,
    since_wall_ms: i64,
    file: bool,
    seq: u64,
    shown: String,
}

/// The phases the daemon reports, and what is published of them.
pub struct Tracker {
    inner: Mutex<Inner>,
    out: mpsc::UnboundedSender<Out>,
    skip: Notify,
    /// Told whenever the phase is set again, for whoever ticks only while
    /// [`Tracker::timed`].
    set: Notify,
    /// Whether a session is under way: a phase, of any kind, is set.
    active: tokio::sync::watch::Sender<bool>,
    cancel: Arc<Cancel>,
    epoch: Instant,
}

impl std::fmt::Debug for Tracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tracker").finish_non_exhaustive()
    }
}

fn wall_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl Tracker {
    pub fn new(timing: Timing) -> (Self, mpsc::UnboundedReceiver<Out>) {
        let (out, rx) = mpsc::unbounded_channel();
        let tracker = Self {
            inner: Mutex::new(Inner {
                skipped: std::collections::BTreeSet::default(),
                taps: Taps::new(timing.escape_window_ms),
                policy: Policy::new(timing),
                timing,
                base: None,
                over: None,
                since_wall_ms: 0,
                file: false,
                seq: 0,
                shown: String::new(),
            }),
            out,
            skip: Notify::new(),
            set: Notify::new(),
            active: tokio::sync::watch::channel(false).0,
            cancel: Arc::default(),
            epoch: Instant::now(),
        };
        (tracker, rx)
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// The session is listening, transcribing or neither; a step or output
    /// phase on top of it wins while it lasts.
    pub fn base(&self, kind: Option<Kind>) {
        let phase = kind.map(|kind| Phase {
            kind,
            name: match kind {
                Kind::Listening => gettext("Listening"),
                Kind::Transcribing | Kind::Step | Kind::Delivering => gettext("Transcribing"),
            },
            ..Default::default()
        });
        self.base_at(self.now_ms(), phase);
    }

    pub fn base_at(&self, now_ms: u64, phase: Option<Phase>) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.base = phase;
        self.apply(&mut inner, now_ms, Ending::Done);
    }

    /// Whether the phases belong to a file job, whose own window speaks.
    pub fn file(&self, file: bool) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .file = file;
    }

    pub fn begin(&self, kind: Kind, name: &str) {
        self.begin_at(self.now_ms(), kind, name);
    }

    pub fn begin_at(&self, now_ms: u64, kind: Kind, name: &str) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.over = Some(Phase {
            kind,
            name: name.to_owned(),
            ..Default::default()
        });
        self.apply(&mut inner, now_ms, Ending::Done);
    }

    /// What the running step says it is doing.
    pub fn report(&self, step: &StepProgress) {
        self.report_at(self.now_ms(), step);
    }

    pub fn report_at(&self, now_ms: u64, step: &StepProgress) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(over) = inner.over.as_mut() else {
            return;
        };
        over.status = activity::clean_status(&step.status);
        over.percent = step.percent.map(|p| p.min(100));
        self.apply(&mut inner, now_ms, Ending::Done);
    }

    pub fn end(&self, ending: Ending) {
        self.end_at(self.now_ms(), ending);
    }

    pub fn end_at(&self, now_ms: u64, ending: Ending) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.over.take().is_some() {
            self.apply(&mut inner, now_ms, ending);
        }
    }

    /// Whether time changes what is said, so [`tick`](Self::tick) is worth
    /// calling: a phase other than listening is under way.
    pub fn timed(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .policy
            .timed()
    }

    /// Whether a session is under way, from its first phase to the end of
    /// its last.
    pub fn active(&self) -> tokio::sync::watch::Receiver<bool> {
        self.active.subscribe()
    }

    /// Resolves once the phase has been set after this (a stored permit
    /// covers one set that came first).
    pub fn phase_set(&self) -> tokio::sync::futures::Notified<'_> {
        self.set.notified()
    }

    /// Time has passed.
    pub fn tick(&self) {
        self.tick_at(self.now_ms());
    }

    pub fn tick_at(&self, now_ms: u64) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let said = inner.policy.tick(now_ms);
        self.say(&mut inner, said);
    }

    /// Ends the wait on the step in progress, if it is one. False when
    /// there is none to end.
    pub fn skip(&self) -> bool {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let name = inner
            .over
            .as_ref()
            .filter(|p| p.kind == Kind::Step)
            .map(|p| p.name.clone());
        let running = name.is_some();
        if let Some(name) = name {
            inner.skipped.insert(name);
            self.skip.notify_waiters();
        }
        running
    }

    /// Whether the user skipped the step called `name` earlier in this
    /// dictation.
    pub fn was_skipped(&self, name: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .skipped
            .contains(name)
    }

    /// The cancel of the dictation under way.
    pub fn cancel(&self) -> Arc<Cancel> {
        Arc::clone(&self.cancel)
    }

    /// A dictation begins: nothing of the one before carries over.
    pub fn begin_dictation(&self) {
        self.cancel.clear();
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.taps.reset();
        inner.skipped.clear();
    }

    /// The user pressed Escape. Once the microphone has closed, one press
    /// skips the step that runs and a second within the window cancels the
    /// dictation; before then Escape is the application's and means nothing
    /// here. What was meant, if anything.
    pub fn escape(&self) -> Option<Tap> {
        self.escape_at(self.now_ms())
    }

    pub fn escape_at(&self, now_ms: u64) -> Option<Tap> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let phase = inner.over.as_ref().or(inner.base.as_ref());
        if !phase.is_some_and(|p| p.kind != Kind::Listening) {
            inner.taps.reset();
            return None;
        }
        let tap = inner.taps.press(now_ms);
        match tap {
            Tap::Skip => {
                let name = inner
                    .over
                    .as_ref()
                    .filter(|p| p.kind == Kind::Step)
                    .map(|p| p.name.clone());
                if let Some(name) = name {
                    inner.skipped.insert(name);
                    self.skip.notify_waiters();
                }
            }
            Tap::Cancel => {
                self.cancel.set();
                self.skip.notify_waiters();
            }
        }
        Some(tap)
    }

    /// The dictation shortcut was pressed. While a finished dictation is
    /// still being processed it starts nothing, so it says what is running
    /// instead and the press is used up (true).
    pub fn busy(&self) -> bool {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let after_listening = inner
            .base
            .as_ref()
            .is_none_or(|b| b.kind != Kind::Listening);
        let Some(phase) = inner.over.clone().filter(|_| after_listening) else {
            return false;
        };
        let words = busy_words(&phase);
        self.say(&mut inner, Some(words));
        true
    }

    /// Resolves when [`skip`](Self::skip) ends a wait begun after this.
    pub fn skipped(&self) -> tokio::sync::futures::Notified<'_> {
        self.skip.notified()
    }

    fn apply(&self, inner: &mut Inner, now_ms: u64, ending: Ending) {
        let phase = inner.over.clone().or_else(|| inner.base.clone());
        let before = inner
            .policy
            .current
            .as_ref()
            .map(|c| (c.phase.kind, c.phase.name.clone()));
        let said = inner.policy.set(now_ms, phase.clone(), ending);
        self.set.notify_one();
        let running = phase.is_some();
        self.active
            .send_if_modified(|active| std::mem::replace(active, running) != running);
        let after = phase.as_ref().map(|p| (p.kind, p.name.clone()));
        if before != after {
            inner.since_wall_ms = wall_ms();
        }
        self.say(inner, said);
        let activity = phase
            .map(|p| Activity {
                kind: p.kind,
                text: p.name,
                status: p.status,
                percent: p.percent,
                since_ms: inner.since_wall_ms,
                show_after_s: inner.timing.show_after_s,
                skippable: p.kind == Kind::Step,
                file: inner.file,
                hint: if p.kind == Kind::Step {
                    gettext("Esc to skip")
                } else {
                    String::new()
                },
            })
            .map(|a| {
                #[expect(
                    clippy::expect_used,
                    reason = "Activity derives Serialize over a unit enum, strings, bools and bounded integers"
                )]
                serde_json::to_string(&a).expect("an activity serialises")
            })
            .unwrap_or_default();
        if activity != inner.shown {
            inner.shown.clone_from(&activity);
            if self.out.send(Out::Activity(activity)).is_err() {
                myna_core::dbg_log!("activity", "activity receiver dropped");
            }
        }
    }

    fn say(&self, inner: &mut Inner, words: Option<String>) {
        if let Some(text) = words {
            inner.seq += 1;
            let announcement = Announcement {
                seq: inner.seq,
                text,
                file: inner.file,
            };
            #[expect(
                clippy::expect_used,
                reason = "Announcement derives Serialize over a string, a bool and a u64 only"
            )]
            let json = serde_json::to_string(&announcement).expect("an announcement serialises");
            if self.out.send(Out::Announcement(json)).is_err() {
                myna_core::dbg_log!("activity", "announcement receiver dropped");
            }
        }
    }
}

impl Progress for Tracker {
    fn begin(&self, kind: Kind, name: &str) {
        Tracker::begin(self, kind, name);
    }

    fn report(&self, step: &StepProgress) {
        Tracker::report(self, step);
    }

    fn end(&self, ending: Ending) {
        Tracker::end(self, ending);
    }

    fn was_skipped(&self, name: &str) -> bool {
        Tracker::was_skipped(self, name)
    }

    fn skipped(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(Tracker::skipped(self))
    }

    fn cancelled(&self) -> bool {
        self.cancel.is_set()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;

    fn timing() -> Timing {
        Timing {
            show_after_s: 5,
            repeat_every_s: 20,
            min_gap_s: 5,
            escape_window_ms: 400,
        }
    }

    fn step(name: &str, status: &str) -> Phase {
        Phase {
            kind: Kind::Step,
            name: name.into(),
            status: status.into(),
            percent: None,
        }
    }

    /// A policy in `phase` since 0, and what it says at each of `times`
    /// (in seconds).
    fn said(phase: Phase, times: &[u64]) -> Vec<(u64, String)> {
        let mut policy = Policy::new(timing());
        policy.set(0, Some(phase), Ending::Done);
        times
            .iter()
            .filter_map(|&t| policy.tick(t * S).map(|words| (t, words)))
            .collect()
    }

    #[test]
    fn a_short_phase_is_never_said() {
        let mut policy = Policy::new(timing());
        policy.set(0, Some(step("Ask AI", "")), Ending::Done);
        assert_eq!(policy.tick(4_999), None);
        assert_eq!(policy.set(4_999, None, Ending::Done), None);
    }

    #[test]
    fn a_long_phase_is_said_at_the_threshold_then_repeated_each_interval() {
        let heard = said(step("Ask AI", ""), &[1, 4, 5, 6, 24, 25, 26, 45, 65, 70]);
        let at: Vec<u64> = heard.iter().map(|(t, _)| *t).collect();
        assert_eq!(at, [5, 25, 45, 65]);
        assert_eq!(
            heard[0].1,
            "Running Ask AI. Press Escape to skip it. Press Escape twice to cancel."
        );
        assert_eq!(heard[1].1, "Still running Ask AI, 25 seconds");
        assert_eq!(heard[3].1, "Still running Ask AI, 1 minute 5 seconds");
    }

    #[test]
    fn nothing_unchanged_is_said_twice_within_the_interval() {
        let heard = said(step("Ask AI", ""), &[5, 6, 7, 10, 15, 24]);
        assert_eq!(heard.len(), 1);
    }

    #[test]
    fn a_changed_status_is_said_but_never_closer_than_the_gap() {
        let mut policy = Policy::new(timing());
        policy.set(0, Some(step("Ask AI", "Thinking")), Ending::Done);
        let first = policy.tick(5 * S).unwrap();
        assert!(first.starts_with("Running Ask AI, Thinking."));
        policy.set(
            6 * S,
            Some(step("Ask AI", "Waiting for approval")),
            Ending::Done,
        );
        assert_eq!(policy.tick(7 * S), None, "too soon after the last");
        assert_eq!(
            policy.tick(10 * S).as_deref(),
            Some("Ask AI: Waiting for approval")
        );
        assert_eq!(policy.tick(11 * S), None);
    }

    #[test]
    fn a_flickering_status_is_said_once_it_settles() {
        let mut policy = Policy::new(timing());
        policy.set(0, Some(step("Ask AI", "a")), Ending::Done);
        policy.tick(5 * S);
        let mut heard = 0;
        for t in 6..20 {
            let status = if t % 2 == 0 { "b" } else { "c" };
            policy.set(t * S, Some(step("Ask AI", status)), Ending::Done);
            heard += usize::from(policy.tick(t * S).is_some());
        }
        assert!(heard <= 2, "said {heard} times in 14 seconds");
    }

    #[test]
    fn percent_and_status_join_the_repeat() {
        let mut policy = Policy::new(timing());
        let mut phase = step("Ask AI", "Thinking");
        phase.percent = Some(40);
        policy.set(0, Some(phase), Ending::Done);
        policy.tick(5 * S);
        assert_eq!(
            policy.tick(25 * S).as_deref(),
            Some("Still running Ask AI, Thinking, 40 percent, 25 seconds")
        );
    }

    #[test]
    fn the_end_of_a_said_phase_is_said_and_of_an_unsaid_one_is_not() {
        let mut policy = Policy::new(timing());
        policy.set(0, Some(step("Ask AI", "")), Ending::Done);
        policy.tick(5 * S);
        assert_eq!(
            policy.set(9 * S, None, Ending::Done).as_deref(),
            Some("Ask AI finished")
        );
        policy.set(10 * S, Some(step("Ask AI", "")), Ending::Done);
        policy.tick(15 * S);
        assert_eq!(
            policy.set(16 * S, None, Ending::Failed).as_deref(),
            Some("Ask AI did not finish")
        );
        policy.set(20 * S, Some(step("Ask AI", "")), Ending::Done);
        policy.tick(25 * S);
        assert_eq!(
            policy.set(26 * S, None, Ending::Skipped).as_deref(),
            Some("Ask AI skipped")
        );
    }

    #[test]
    fn the_next_phase_is_said_from_its_own_start() {
        let mut policy = Policy::new(timing());
        policy.set(0, Some(step("Ask AI", "")), Ending::Done);
        policy.tick(5 * S);
        let finished = policy.set(
            8 * S,
            Some(Phase {
                kind: Kind::Delivering,
                name: "File".into(),
                ..Default::default()
            }),
            Ending::Done,
        );
        assert_eq!(finished.as_deref(), Some("Ask AI finished"));
        assert_eq!(policy.tick(12 * S), None, "not five seconds into it");
        assert_eq!(policy.tick(13 * S).as_deref(), Some("Delivering to File"));
    }

    #[test]
    fn listening_is_never_said() {
        let heard = said(
            Phase {
                kind: Kind::Listening,
                name: "Listening".into(),
                ..Default::default()
            },
            &[5, 30, 600],
        );
        assert_eq!(heard, <[(u64, String); 0]>::default());
    }

    #[test]
    fn a_long_transcription_is_said_and_repeated() {
        let phase = Phase {
            kind: Kind::Transcribing,
            name: "Transcribing".into(),
            ..Default::default()
        };
        let heard = said(phase, &[5, 25]);
        assert_eq!(heard[0].1, "Transcribing. Press Escape twice to cancel.");
        assert_eq!(heard[1].1, "Still transcribing, 25 seconds");
    }

    #[test]
    fn elapsed_time_is_said_in_the_largest_units() {
        for (s, words) in [
            (1, "1 second"),
            (40, "40 seconds"),
            (60, "1 minute"),
            (125, "2 minutes 5 seconds"),
            (3600, "1 hour"),
            (3725, "1 hour 2 minutes"),
        ] {
            assert_eq!(elapsed_words(s), words, "{s} s");
        }
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<Out>) -> Vec<Out> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn activities(out: &[Out]) -> Vec<Activity> {
        out.iter()
            .filter_map(|o| match o {
                Out::Activity(json) => Activity::parse(json),
                Out::Announcement(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_step_is_published_with_what_it_reports_and_cleared_when_it_ends() {
        let (tracker, mut rx) = Tracker::new(timing());
        tracker.begin_at(0, Kind::Step, "Ask AI");
        tracker.report_at(
            1000,
            &StepProgress {
                status: "Thinking\n".into(),
                percent: Some(250),
            },
        );
        tracker.end_at(2000, Ending::Done);
        let out = drain(&mut rx);
        let seen = activities(&out);
        assert_eq!(seen.len(), 2);
        assert_eq!(
            (seen[0].text.as_str(), seen[0].status.as_str()),
            ("Ask AI", "")
        );
        assert!(seen[0].skippable && seen[0].since_ms > 1_700_000_000_000);
        assert_eq!(seen[0].hint, "Esc to skip");
        assert_eq!(seen[1].status, "Thinking");
        assert_eq!(seen[1].percent, Some(100));
        assert_eq!(
            seen[1].since_ms, seen[0].since_ms,
            "a status is not a new phase"
        );
        assert_eq!(out.last(), Some(&Out::Activity(String::new())));
    }

    #[test]
    fn announcements_carry_a_new_seq_each_and_the_file_flag() {
        let (tracker, mut rx) = Tracker::new(timing());
        tracker.file(true);
        tracker.begin_at(0, Kind::Step, "Ask AI");
        tracker.tick_at(5 * S);
        tracker.tick_at(25 * S);
        tracker.end_at(26 * S, Ending::Done);
        let spoken: Vec<Announcement> = drain(&mut rx)
            .into_iter()
            .filter_map(|o| match o {
                Out::Announcement(json) => Announcement::parse(&json),
                Out::Activity(_) => None,
            })
            .collect();
        assert_eq!(spoken.iter().map(|a| a.seq).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(spoken.iter().all(|a| a.file));
        assert_eq!(spoken[2].text, "Ask AI finished");
    }

    #[test]
    fn a_step_over_the_session_wins_and_the_session_returns_after_it() {
        let (tracker, mut rx) = Tracker::new(timing());
        tracker.base_at(
            0,
            Some(Phase {
                kind: Kind::Transcribing,
                name: "Transcribing".into(),
                ..Default::default()
            }),
        );
        tracker.begin_at(S, Kind::Step, "Ask AI");
        tracker.end_at(2 * S, Ending::Done);
        let seen = activities(&drain(&mut rx));
        let kinds: Vec<Kind> = seen.iter().map(|a| a.kind).collect();
        assert_eq!(kinds, [Kind::Transcribing, Kind::Step, Kind::Transcribing]);
    }

    #[test]
    fn skip_ends_only_a_step() {
        let (tracker, _rx) = Tracker::new(timing());
        assert!(!tracker.skip());
        tracker.begin_at(0, Kind::Delivering, "File");
        assert!(!tracker.skip());
        tracker.begin_at(0, Kind::Step, "Ask AI");
        assert!(tracker.skip());
    }

    fn processing(tracker: &Tracker, kind: Kind) {
        tracker.base_at(
            0,
            Some(Phase {
                kind,
                name: "Transcribing".into(),
                ..Default::default()
            }),
        );
    }

    #[test]
    fn escape_while_the_user_is_talking_or_idle_means_nothing() {
        let (tracker, _rx) = Tracker::new(timing());
        assert_eq!(tracker.escape_at(0), None, "idle");
        processing(&tracker, Kind::Listening);
        assert_eq!(tracker.escape_at(100), None, "listening");
        assert_eq!(
            tracker.escape_at(200),
            None,
            "two presses while listening are the application's"
        );
        assert!(!tracker.cancel().is_set());
    }

    #[test]
    fn one_escape_skips_the_step_and_two_cancel_the_dictation() {
        let (tracker, _rx) = Tracker::new(timing());
        processing(&tracker, Kind::Transcribing);
        tracker.begin_at(0, Kind::Step, "Ask AI");
        assert_eq!(tracker.escape_at(1_000), Some(Tap::Skip));
        assert!(!tracker.cancel().is_set());
        assert_eq!(tracker.escape_at(1_300), Some(Tap::Cancel));
        assert!(tracker.cancel().is_set());
    }

    #[test]
    fn two_escapes_further_apart_than_the_window_cancel_nothing() {
        let (tracker, _rx) = Tracker::new(timing());
        processing(&tracker, Kind::Transcribing);
        tracker.escape_at(1_000);
        assert_eq!(tracker.escape_at(1_500), Some(Tap::Skip));
        assert!(!tracker.cancel().is_set());
    }

    #[test]
    fn one_escape_marks_the_running_step_skipped() {
        let (tracker, _rx) = Tracker::new(timing());
        processing(&tracker, Kind::Transcribing);
        tracker.begin_at(0, Kind::Step, "Ask AI");
        tracker.escape_at(0);
        assert!(tracker.was_skipped("Ask AI"));
        tracker.begin_dictation();
        tracker.begin_at(0, Kind::Delivering, "File");
        tracker.escape_at(0);
        assert!(!tracker.was_skipped("File"));
    }

    #[test]
    fn escape_on_the_real_clock_skips_the_step() {
        let (tracker, _rx) = Tracker::new(timing());
        processing(&tracker, Kind::Transcribing);
        tracker.begin(Kind::Step, "Ask AI");
        assert_eq!(tracker.escape(), Some(Tap::Skip));
    }

    #[test]
    fn a_step_after_a_step_is_a_new_phase_that_ends_the_first() {
        let mut policy = Policy::new(timing());
        policy.set(0, Some(step("Ask AI", "")), Ending::Done);
        assert!(policy.tick(6 * S).is_some());
        assert_eq!(
            policy.set(7 * S, Some(step("Translate", "")), Ending::Done),
            Some("Ask AI finished".into())
        );
    }

    #[test]
    fn the_session_is_published_as_listening_or_transcribing() {
        let (tracker, mut rx) = Tracker::new(timing());
        tracker.base(Some(Kind::Listening));
        tracker.base(Some(Kind::Transcribing));
        let seen = activities(&drain(&mut rx));
        assert_eq!(
            seen.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(),
            ["Listening", "Transcribing"]
        );
        assert!(seen.iter().all(|a| a.hint.is_empty() && !a.skippable));
    }

    #[test]
    fn the_clock_ticks_announce_a_phase_that_has_run_long_enough() {
        let (tracker, mut rx) = Tracker::new(Timing {
            show_after_s: 0,
            ..timing()
        });
        tracker.begin(Kind::Step, "Ask AI");
        tracker.tick();
        assert!(
            drain(&mut rx)
                .iter()
                .any(|o| matches!(o, Out::Announcement(_)))
        );
    }

    #[test]
    fn a_new_dictation_forgets_the_last_one_s_cancel_and_first_press() {
        let (tracker, _rx) = Tracker::new(timing());
        processing(&tracker, Kind::Transcribing);
        tracker.escape_at(0);
        tracker.escape_at(100);
        assert!(tracker.cancel().is_set());
        tracker.begin_dictation();
        assert!(!tracker.cancel().is_set());
        tracker.escape_at(150);
        tracker.begin_dictation();
        assert_eq!(
            tracker.escape_at(200),
            Some(Tap::Skip),
            "the press before did not carry over"
        );
    }

    #[tokio::test]
    async fn a_cancel_ends_the_wait_on_a_step_and_wakes_whoever_waits_for_it() {
        let (tracker, _rx) = Tracker::new(timing());
        let tracker = Arc::new(tracker);
        processing(&tracker, Kind::Transcribing);
        tracker.begin_at(0, Kind::Step, "Ask AI");
        let (skipped, cancelled) = (Arc::clone(&tracker), tracker.cancel());
        let step = tokio::spawn(async move { skipped.skipped().await });
        let waiter = tokio::spawn(async move { cancelled.wait().await });
        tokio::task::yield_now().await;
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                tracker.cancel().wait()
            )
            .await
            .is_err(),
            "nothing is cancelled yet"
        );
        tracker.escape_at(0);
        tracker.escape_at(100);
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            step.await.unwrap();
            waiter.await.unwrap();
        })
        .await
        .expect("both woke");
        tokio::time::timeout(
            std::time::Duration::from_millis(50),
            tracker.cancel().wait(),
        )
        .await
        .expect("a cancel already made is not waited for");
    }

    #[test]
    fn the_dictation_shortcut_says_what_runs_once_the_microphone_is_closed() {
        let (tracker, mut rx) = Tracker::new(timing());
        assert!(!tracker.busy(), "idle: the press starts a dictation");
        processing(&tracker, Kind::Listening);
        tracker.begin_at(0, Kind::Step, "Ask AI");
        assert!(
            !tracker.busy(),
            "a step while still talking: the press stops it"
        );
        processing(&tracker, Kind::Transcribing);
        assert!(tracker.busy());
        tracker.end_at(S, Ending::Done);
        assert!(
            !tracker.busy(),
            "nothing runs that the press could be refused for"
        );
        tracker.begin_at(2 * S, Kind::Delivering, "Clipboard");
        assert!(tracker.busy());
        let said: Vec<String> = drain(&mut rx)
            .into_iter()
            .filter_map(|o| match o {
                Out::Announcement(json) => Announcement::parse(&json).map(|a| a.text),
                Out::Activity(_) => None,
            })
            .collect();
        assert_eq!(
            said,
            [
                "Still running Ask AI. Press Escape to skip it.",
                "Still delivering to Clipboard"
            ]
        );
    }

    #[test]
    fn a_skipped_step_stays_skipped_for_the_rest_of_the_dictation() {
        let (tracker, _rx) = Tracker::new(timing());
        tracker.begin_at(0, Kind::Step, "Ask AI");
        assert!(!tracker.was_skipped("Ask AI"));
        assert!(tracker.skip());
        tracker.end_at(S, Ending::Skipped);
        assert!(tracker.was_skipped("Ask AI"));
        assert!(!tracker.was_skipped("Translate"));
        tracker.begin_dictation();
        assert!(
            !tracker.was_skipped("Ask AI"),
            "a new dictation runs it again"
        );
    }

    #[test]
    fn time_matters_only_while_a_phase_other_than_listening_is_under_way() {
        let mut policy = Policy::new(timing());
        assert!(!policy.timed(), "idle");
        let listening = Phase {
            kind: Kind::Listening,
            name: "Listening".into(),
            ..Phase::default()
        };
        policy.set(0, Some(listening), Ending::Done);
        assert!(!policy.timed(), "listening says nothing as time passes");
        policy.set(S, Some(step("Ask AI", "")), Ending::Done);
        assert!(policy.timed());
        policy.set(2 * S, None, Ending::Done);
        assert!(!policy.timed(), "a finished phase");
    }

    #[tokio::test]
    async fn a_tracker_says_when_its_phase_was_set() {
        let (tracker, _out) = Tracker::new(timing());
        assert!(!tracker.timed());
        tracker.begin(Kind::Step, "Ask AI");
        tracker.phase_set().await;
        assert!(tracker.timed());
        tracker.end(Ending::Done);
        tracker.phase_set().await;
        assert!(!tracker.timed());
    }

    #[tokio::test]
    async fn a_tracker_is_active_from_the_first_phase_to_the_last() {
        let (tracker, _out) = Tracker::new(timing());
        let active = tracker.active();
        assert!(!*active.borrow());
        tracker.base(Some(Kind::Listening));
        assert!(*active.borrow());
        tracker.begin(Kind::Step, "Ask AI");
        assert!(*active.borrow());
        tracker.end(Ending::Done);
        assert!(*active.borrow(), "still listening");
        tracker.base(None);
        assert!(!*active.borrow());
    }
}
