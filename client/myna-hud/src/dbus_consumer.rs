//! `dbus_consumer` — the `com.canonical.Myna.Dictation` consumer (feature 004; contracts
//! `dbus-interface.md` C8/C9 + `extension.md` RC7–RC8 (formerly X7–X8,
//! re-homed to the renderer by the 2026-08-26 architecture revision). Ported
//! from `extensions/myna-shell/dbus.js`.
//!
//! Dormant while the name has no owner (no proxy, no state emissions — RC7);
//! activates on name-appeared (connects + reflects the current State — RC8)
//! and clears to idle on name-vanished (daemon crash/exit).
//!
//! All updates arrive one way: the standard
//! `org.freedesktop.DBus.Properties.PropertiesChanged` signal. The proxy
//! applies it to its property cache before emitting, so we simply re-read
//! the cached `State`/`StatusMessage`/`AudioRms`/`AudioPeak` and forward what
//! changed. This is the one push channel that works for EVERY publisher,
//! confined or not (contract `dbus-interface.md` §Confinement) — which is
//! why the interface defines no custom signals.
//!
//! **Levels are never deduplicated** (R16a): the renderer uses *arrival
//! time*, not value, to detect a stale stream, so a steady voice — which
//! legitimately repeats the same quantized RMS/peak for consecutive pumps —
//! must keep refreshing that timestamp. The *state descriptor* IS
//! deduplicated, because the publisher pushes the whole property set on
//! every level tick and re-emitting an unchanged state would restart notice
//! timers.
//!
//! The bus plumbing lives behind seams so the lifecycle is contract-testable
//! headless ([`tests/dbus_consumer.rs`]): this module owns the *rules*, and
//! the zbus wiring (T124) drives it.

use myna_core::activity::{Activity, Announcement};

/// The bus name and object the consumer watches.
pub const BUS_NAME: &str = "com.canonical.Myna.Dictation";
pub const OBJECT_PATH: &str = "/com/canonical/Myna/Dictation";

/// A snapshot of the interface's properties, as read from the proxy's cache
/// (E1/E2/E3).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub state: String,
    pub status_message: String,
    pub audio_rms: f64,
    pub audio_peak: f64,
    /// The `hud-style` nick the publisher wants drawn. Empty from a publisher
    /// that predates the property, which the renderer reads as its default —
    /// the additive-compatibility rule, C8.
    pub hud_style: String,
    /// The `Activity` and `Announcement` JSON; empty from a publisher that
    /// predates them.
    pub activity: String,
    pub announcement: String,
    /// Text a processing graph holds back from the field (`DraftText`),
    /// and the recogniser's guess after it (`DraftTail`). Empty unless a
    /// graph is holding; never logged.
    pub draft_text: String,
    pub draft_tail: String,
}

type StateCallback = Box<dyn Fn(&str, &str)>;
type LevelCallback = Box<dyn Fn(f64, f64)>;
type AvailabilityCallback = Box<dyn Fn(bool)>;
type HudStyleCallback = Box<dyn Fn(&str)>;
type ActivityCallback = Box<dyn Fn(Option<Activity>)>;
type AnnouncementCallback = Box<dyn Fn(&Announcement)>;
type DraftCallback = Box<dyn Fn(&str, &str)>;

/// Builder for [`DictationService`] — the callbacks are all optional, in the
/// GJS original's spirit.
#[derive(Default)]
#[expect(
    clippy::struct_field_names,
    reason = "builder callback fields all follow the on_* event naming convention"
)]
pub struct DictationServiceBuilder {
    on_state_changed: Option<StateCallback>,
    on_level: Option<LevelCallback>,
    on_availability_changed: Option<AvailabilityCallback>,
    on_hud_style_changed: Option<HudStyleCallback>,
    on_activity_changed: Option<ActivityCallback>,
    on_announcement: Option<AnnouncementCallback>,
    on_draft_changed: Option<DraftCallback>,
}

impl std::fmt::Debug for DictationServiceBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DictationServiceBuilder")
            .finish_non_exhaustive()
    }
}

impl DictationServiceBuilder {
    /// Called with `(state, status_message)` on every transition, on
    /// name-appeared (reflecting the current State), and with `("idle", "")`
    /// on name-vanished.
    #[must_use]
    pub fn on_state_changed(mut self, f: impl Fn(&str, &str) + 'static) -> Self {
        self.on_state_changed = Some(Box::new(f));
        self
    }

    /// Called for every level arrival — never deduplicated (R16a).
    #[must_use]
    pub fn on_level(mut self, f: impl Fn(f64, f64) + 'static) -> Self {
        self.on_level = Some(Box::new(f));
        self
    }

    /// Called when the name gains/loses an owner.
    #[must_use]
    pub fn on_availability_changed(mut self, f: impl Fn(bool) + 'static) -> Self {
        self.on_availability_changed = Some(Box::new(f));
        self
    }

    /// Called with the `hud-style` nick whenever the publisher changes it,
    /// and once on name-appeared. Deduplicated: switching the meter tears
    /// down and rebuilds a widget, so re-asserting an unchanged style on
    /// every level tick would be a visible cost at ~20 Hz.
    #[must_use]
    pub fn on_hud_style_changed(mut self, f: impl Fn(&str) + 'static) -> Self {
        self.on_hud_style_changed = Some(Box::new(f));
        self
    }

    /// Called with what the daemon is doing whenever that changes, and with
    /// none when it stops or the publisher goes.
    #[must_use]
    pub fn on_activity_changed(mut self, f: impl Fn(Option<Activity>) + 'static) -> Self {
        self.on_activity_changed = Some(Box::new(f));
        self
    }

    /// Called once per announcement the publisher makes after the HUD saw
    /// the name; one already there when it appeared is not replayed.
    #[must_use]
    pub fn on_announcement(mut self, f: impl Fn(&Announcement) + 'static) -> Self {
        self.on_announcement = Some(Box::new(f));
        self
    }

    /// Called with `(text, tail)` whenever the held draft changes, and with
    /// two empty strings when the publisher goes.
    #[must_use]
    pub fn on_draft_changed(mut self, f: impl Fn(&str, &str) + 'static) -> Self {
        self.on_draft_changed = Some(Box::new(f));
        self
    }

    pub fn build(self) -> DictationService {
        DictationService {
            on_draft_changed: self.on_draft_changed,
            last_draft: None,
            on_activity_changed: self.on_activity_changed,
            on_announcement: self.on_announcement,
            last_activity: None,
            last_announcement: None,
            on_state_changed: self.on_state_changed,
            on_level: self.on_level,
            on_availability_changed: self.on_availability_changed,
            on_hud_style_changed: self.on_hud_style_changed,
            watching: false,
            available: false,
            last_state: None,
            last_hud_style: None,
        }
    }
}

/// Consumes `com.canonical.Myna.Dictation` and reports state/level/availability to the
/// application.
pub struct DictationService {
    on_state_changed: Option<StateCallback>,
    on_level: Option<LevelCallback>,
    on_availability_changed: Option<AvailabilityCallback>,
    on_hud_style_changed: Option<HudStyleCallback>,
    on_activity_changed: Option<ActivityCallback>,
    on_announcement: Option<AnnouncementCallback>,
    on_draft_changed: Option<DraftCallback>,
    /// The last `(text, tail)` draft emitted: every level tick re-sends it.
    last_draft: Option<(String, String)>,
    last_activity: Option<String>,
    last_announcement: Option<u64>,
    watching: bool,
    available: bool,
    /// The last `(state, status_message)` pair emitted, for the dedup rule.
    last_state: Option<(String, String)>,
    /// The last `hud-style` nick emitted, for the same reason.
    last_hud_style: Option<String>,
}

impl std::fmt::Debug for DictationService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DictationService").finish_non_exhaustive()
    }
}

impl DictationService {
    pub fn builder() -> DictationServiceBuilder {
        DictationServiceBuilder::default()
    }

    /// Start watching the name. Dormant until it has an owner (RC7).
    pub fn enable(&mut self) {
        self.watching = true;
    }

    /// The name gained an owner: connect and reflect the current State (RC8).
    /// Driven by the bus wiring (or a test).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "public bus-event API takes owned Snapshot"
    )]
    pub fn simulate_name_appeared(&mut self, snapshot: Snapshot) {
        if !self.watching {
            return;
        }
        self.available = true;
        if let Some(cb) = &self.on_availability_changed {
            cb(true);
        }
        self.announced_before(&snapshot);
        self.reflect(&snapshot);
    }

    /// An announcement already made when the name appeared is old news.
    fn announced_before(&mut self, snapshot: &Snapshot) {
        self.last_announcement = Announcement::parse(&snapshot.announcement).map(|a| a.seq);
    }

    /// The name lost its owner: clear to idle rather than freezing in an
    /// active state (RC8, the daemon-crash edge case).
    pub fn simulate_name_vanished(&mut self) {
        if !self.watching {
            return;
        }
        self.available = false;
        self.last_state = Some((crate::states::wire::IDLE.to_string(), String::new()));
        // The style is deliberately NOT cleared here. State is session data
        // and a dead publisher means "not dictating"; the style is a standing
        // preference, and resetting the meter to the default every time the
        // daemon restarts would be a visible flicker that says nothing true.
        // A publisher that comes back re-asserts it on name-appeared anyway.
        if let Some(cb) = &self.on_state_changed {
            cb(crate::states::wire::IDLE, "");
        }
        self.reflect_activity("");
        self.reflect_draft("", "");
        self.last_announcement = None;
        if let Some(cb) = &self.on_availability_changed {
            cb(false);
        }
    }

    /// A `PropertiesChanged` push: forward the state (deduplicated) and the
    /// levels (never deduplicated).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "public bus-event API takes owned Snapshot"
    )]
    pub fn simulate_properties_changed(&mut self, snapshot: Snapshot) {
        if !self.watching || !self.available {
            return;
        }
        self.reflect(&snapshot);
    }

    fn reflect_activity(&mut self, json: &str) {
        if self.last_activity.as_deref() != Some(json) {
            self.last_activity = Some(json.to_owned());
            if let Some(cb) = &self.on_activity_changed {
                cb(Activity::parse(json));
            }
        }
    }

    fn reflect_draft(&mut self, text: &str, tail: &str) {
        let held = (text.to_owned(), tail.to_owned());
        if self.last_draft.as_ref() != Some(&held) {
            self.last_draft = Some(held);
            if let Some(cb) = &self.on_draft_changed {
                cb(text, tail);
            }
        }
    }

    fn reflect(&mut self, snapshot: &Snapshot) {
        if self.last_hud_style.as_deref() != Some(snapshot.hud_style.as_str()) {
            self.last_hud_style = Some(snapshot.hud_style.clone());
            if let Some(cb) = &self.on_hud_style_changed {
                cb(&snapshot.hud_style);
            }
        }
        let pair = (snapshot.state.clone(), snapshot.status_message.clone());
        if self.last_state.as_ref() != Some(&pair) {
            self.last_state = Some(pair);
            if let Some(cb) = &self.on_state_changed {
                cb(&snapshot.state, &snapshot.status_message);
            }
        }
        self.reflect_activity(&snapshot.activity);
        self.reflect_draft(&snapshot.draft_text, &snapshot.draft_tail);
        if let Some(said) = Announcement::parse(&snapshot.announcement) {
            if self.last_announcement != Some(said.seq) {
                self.last_announcement = Some(said.seq);
                if let Some(cb) = &self.on_announcement {
                    cb(&said);
                }
            }
        }
        // Arrival time is part of the stale-decay contract: forward every
        // level update, identical or not (R16a).
        if let Some(cb) = &self.on_level {
            cb(snapshot.audio_rms, snapshot.audio_peak);
        }
    }
}
