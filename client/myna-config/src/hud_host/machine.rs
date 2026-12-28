//! The supervision rules, pure: events in, actions out. The caller owns the
//! clock, the timers and the processes. The restart policy is the GNOME
//! extension's (`extensions/myna-shell/respawn.js`).

/// First retry delay; each further retry doubles it.
pub const BASE_BACKOFF_MS: u64 = 500;
pub const MAX_BACKOFF_MS: u64 = 30_000;
/// Consecutive failures tolerated before going dormant.
pub const RESTART_BUDGET: u32 = 5;
/// A run this long clears the tally.
pub const HEALTHY_UPTIME_MS: u64 = 60_000;
/// How long a terminated HUD may take before it is killed.
pub const TERM_GRACE_MS: u64 = 3_000;
/// The HUD's exit status for "this session cannot host me".
pub const EXIT_CANNOT_HOST: i32 = 78;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The daemon owns the bus name.
    NameOwned,
    /// The daemon dropped the bus name (or there never was one).
    NameLost,
    /// The HUD is gone. `code` is its exit status, None when a signal ended it.
    Exited { code: Option<i32>, now_ms: u64 },
    /// The HUD could not be started at all.
    SpawnFailed { now_ms: u64 },
    /// The restart delay `Action::ArmRestart` asked for has passed.
    RestartDue,
    /// The grace `Action::ArmKill` asked for has passed.
    KillDue,
    /// Spawn happened at this time (the clock for uptime).
    Spawned { now_ms: u64 },
    /// snapd started (true) or stopped (false) holding a refresh of the
    /// snap back for a running app.
    RefreshHeld(bool),
    /// With a refresh held, the daemon has nothing for this child to show:
    /// a resident one goes.
    Quiet,
    /// The host itself is ending, the daemon possibly still up.
    Shutdown,
    /// The daemon has something for a pill: a state other than idle, or an
    /// activity.
    Wanted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Tell the daemon a pill is coming (`RegisterClient`); always ahead of
    /// the `Spawn` it accompanies, so a dictation during the HUD's slow start
    /// does not fall back to a toast.
    Register,
    /// Withdraw that: this host no longer intends to show a pill.
    Unregister,
    Spawn,
    Terminate,
    Kill,
    ArmRestart(u64),
    CancelRestart,
    ArmKill(u64),
    CancelKill,
    /// The child quit idle: look at what the daemon wants now, in case it
    /// changed between the child's decision and its exit.
    Recheck,
    /// The child parked for a held refresh: the daemon may be the last thing
    /// in snapd's way, so ask now rather than at the next poll.
    Aside,
    /// Logged once per cause.
    Log(Note),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    CannotHost,
    Dormant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Child {
    None,
    Running {
        since_ms: u64,
    },
    /// Asked to stop; `then_start` when the name came back meanwhile.
    Stopping {
        then_start: bool,
    },
    Backoff,
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent HUD host supervisor state flags"
)]
pub struct Machine {
    owned: bool,
    child: Child,
    failures: u32,
    /// The HUD said this session cannot host it.
    refused: bool,
    dormant: bool,
    /// The daemon holds our `RegisterClient` (its registry dies with it).
    registered: bool,
    grace_ms: u64,
    /// snapd holds a refresh back for a running app: children quit when they
    /// have nothing to show, and are started again when they have.
    held: bool,
    /// The child running was started asking to quit when idle: a clean exit
    /// is that.
    child_quits_idle: bool,
    /// Down, and to be started when the daemon has something to show.
    parked: bool,
    /// The child was stopped to wait for that.
    stop_to_park: bool,
}

impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}

impl Machine {
    pub fn new() -> Self {
        Self {
            owned: false,
            child: Child::None,
            failures: 0,
            refused: false,
            dormant: false,
            registered: false,
            grace_ms: TERM_GRACE_MS,
            held: false,
            child_quits_idle: false,
            parked: false,
            stop_to_park: false,
        }
    }

    /// Whether a child started now should be asked to quit when idle.
    pub fn held(&self) -> bool {
        self.held
    }

    /// How long a terminated HUD may take before it is killed.
    #[must_use]
    pub fn with_grace(mut self, grace_ms: u64) -> Self {
        self.grace_ms = grace_ms;
        self
    }

    /// Whether a HUD process exists (running or being stopped).
    pub fn parked(&self) -> bool {
        self.parked
    }

    pub fn has_child(&self) -> bool {
        matches!(self.child, Child::Running { .. } | Child::Stopping { .. })
    }

    pub fn step(&mut self, event: Event) -> Vec<Action> {
        match event {
            Event::NameOwned => self.name_owned(),
            Event::NameLost => self.name_lost(),
            Event::Shutdown => {
                let mut actions = self.unregister();
                actions.extend(self.name_lost());
                actions
            }
            Event::Spawned { now_ms } => {
                self.child = Child::Running { since_ms: now_ms };
                self.child_quits_idle = self.held;
                vec![]
            }
            Event::RefreshHeld(held) => {
                self.held = held;
                if !held && self.parked && self.startable() && self.child == Child::None {
                    self.parked = false;
                    vec![Action::Spawn]
                } else {
                    vec![]
                }
            }
            Event::Quiet => {
                if self.held
                    && !self.child_quits_idle
                    && matches!(self.child, Child::Running { .. })
                {
                    self.child = Child::Stopping { then_start: false };
                    self.stop_to_park = true;
                    vec![Action::Terminate, Action::ArmKill(self.grace_ms)]
                } else {
                    vec![]
                }
            }
            Event::Exited { code, now_ms } => self.exited(code, now_ms),
            Event::Wanted => {
                if self.parked && self.startable() && self.child == Child::None {
                    self.parked = false;
                    vec![Action::Spawn]
                } else {
                    vec![]
                }
            }
            Event::SpawnFailed { now_ms } => self.exited(None, now_ms),
            Event::RestartDue => {
                if self.child == Child::Backoff && self.owned {
                    self.child = Child::None;
                    vec![Action::Spawn]
                } else {
                    vec![]
                }
            }
            Event::KillDue => {
                if matches!(self.child, Child::Stopping { .. }) {
                    vec![Action::Kill]
                } else {
                    vec![]
                }
            }
        }
    }

    fn startable(&self) -> bool {
        self.owned && !self.refused && !self.dormant
    }

    fn name_owned(&mut self) -> Vec<Action> {
        if self.owned {
            return vec![];
        }
        self.owned = true;
        if !self.startable() {
            return vec![];
        }
        // Intent first: the HUD takes seconds to register itself, and the
        // daemon shows toasts while nothing is registered.
        self.registered = true;
        let mut actions = vec![Action::Register];
        match self.child {
            Child::None => actions.push(Action::Spawn),
            Child::Stopping { .. } => self.child = Child::Stopping { then_start: true },
            Child::Running { .. } | Child::Backoff => {}
        }
        actions
    }

    /// Withdraw the registration, if there is one to withdraw.
    fn unregister(&mut self) -> Vec<Action> {
        if std::mem::take(&mut self.registered) {
            vec![Action::Unregister]
        } else {
            vec![]
        }
    }

    fn name_lost(&mut self) -> Vec<Action> {
        if !self.owned {
            return vec![];
        }
        self.owned = false;
        self.parked = false;
        self.stop_to_park = false;
        // The registry went with the daemon.
        self.registered = false;
        // A new daemon lifetime is a fresh incident.
        self.failures = 0;
        self.dormant = false;
        match self.child {
            Child::Running { .. } => {
                self.child = Child::Stopping { then_start: false };
                vec![Action::Terminate, Action::ArmKill(self.grace_ms)]
            }
            Child::Stopping { .. } => {
                self.child = Child::Stopping { then_start: false };
                vec![]
            }
            Child::Backoff => {
                self.child = Child::None;
                vec![Action::CancelRestart]
            }
            Child::None => vec![],
        }
    }

    /// One more consecutive failure: back off, or give up.
    fn fail(&mut self) -> Vec<Action> {
        self.failures += 1;
        if self.failures > RESTART_BUDGET {
            self.dormant = true;
            let mut actions = self.unregister();
            actions.push(Action::Log(Note::Dormant));
            return actions;
        }
        self.child = Child::Backoff;
        let delay = BASE_BACKOFF_MS
            .saturating_mul(1 << (self.failures - 1))
            .min(MAX_BACKOFF_MS);
        vec![Action::ArmRestart(delay)]
    }

    fn exited(&mut self, code: Option<i32>, now_ms: u64) -> Vec<Action> {
        match self.child {
            Child::Stopping { then_start } => {
                self.failures = 0;
                self.child = Child::None;
                let mut actions = vec![Action::CancelKill];
                if then_start && self.startable() {
                    actions.push(Action::Spawn);
                } else if std::mem::take(&mut self.stop_to_park) && self.startable() {
                    self.parked = true;
                    actions.extend([Action::Recheck, Action::Aside]);
                }
                actions
            }
            Child::Running { since_ms } => {
                self.child = Child::None;
                if code == Some(EXIT_CANNOT_HOST) {
                    self.refused = true;
                    let mut actions = self.unregister();
                    actions.push(Action::Log(Note::CannotHost));
                    return actions;
                }
                if self.child_quits_idle && code == Some(0) {
                    if self.held {
                        self.parked = true;
                        return vec![Action::Recheck, Action::Aside];
                    }
                    return vec![Action::Spawn];
                }
                let uptime = now_ms.saturating_sub(since_ms);
                if uptime >= HEALTHY_UPTIME_MS {
                    self.failures = 0;
                }
                self.fail()
            }
            // A spawn that failed before `Spawned` arrived.
            Child::None if self.startable() => self.fail(),
            Child::None | Child::Backoff => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> Machine {
        let mut m = Machine::new();
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
        m.step(Event::Spawned { now_ms: 0 });
        m
    }

    fn crash(m: &mut Machine, now_ms: u64) -> Vec<Action> {
        m.step(Event::Exited {
            code: Some(1),
            now_ms,
        })
    }

    fn held_running() -> Machine {
        let mut m = Machine::new();
        m.step(Event::RefreshHeld(true));
        m.step(Event::NameOwned);
        m.step(Event::Spawned { now_ms: 0 });
        m
    }

    fn quit_clean(m: &mut Machine) -> Vec<Action> {
        m.step(Event::Exited {
            code: Some(0),
            now_ms: 30_000,
        })
    }

    #[test]
    fn a_resident_hud_is_not_sent_away_without_a_held_refresh() {
        let mut m = running();
        assert!(!m.held());
        assert_eq!(m.step(Event::Quiet), <[Action; 0]>::default());
        assert_eq!(quit_clean(&mut m), [Action::ArmRestart(BASE_BACKOFF_MS)]);
    }

    #[test]
    fn a_held_refresh_sends_a_quiet_resident_child_away_to_wait() {
        let mut m = running();
        m.step(Event::RefreshHeld(true));
        assert_eq!(
            m.step(Event::Quiet),
            [Action::Terminate, Action::ArmKill(TERM_GRACE_MS)]
        );
        let actions = m.step(Event::Exited {
            code: Some(0),
            now_ms: 100,
        });
        assert_eq!(
            actions,
            [Action::CancelKill, Action::Recheck, Action::Aside]
        );
        assert_eq!(m.step(Event::Wanted), [Action::Spawn]);
        m.step(Event::Spawned { now_ms: 200 });
        assert!(m.has_child());
    }

    #[test]
    fn a_child_started_while_held_quits_by_itself_and_waits() {
        let mut m = held_running();
        assert_eq!(m.step(Event::Quiet), <[Action; 0]>::default());
        assert_eq!(quit_clean(&mut m), [Action::Recheck, Action::Aside]);
        assert!(!m.has_child());
        assert_eq!(m.step(Event::Wanted), [Action::Spawn]);
        m.step(Event::Spawned { now_ms: 31_000 });
        assert_eq!(m.step(Event::Wanted), <[Action; 0]>::default());
    }

    #[test]
    fn the_refresh_landing_brings_a_waiting_child_back() {
        let mut m = held_running();
        quit_clean(&mut m);
        assert_eq!(m.step(Event::RefreshHeld(false)), [Action::Spawn]);
        m.step(Event::Spawned { now_ms: 40_000 });
        assert!(!m.held());
        assert_eq!(m.step(Event::Quiet), <[Action; 0]>::default());
    }

    #[test]
    fn a_child_that_quits_after_the_hold_ended_is_started_again() {
        let mut m = held_running();
        m.step(Event::RefreshHeld(false));
        assert_eq!(quit_clean(&mut m), [Action::Spawn]);
    }

    #[test]
    fn a_crash_while_held_still_backs_off() {
        let mut m = held_running();
        assert_eq!(crash(&mut m, 10), [Action::ArmRestart(BASE_BACKOFF_MS)]);
    }

    #[test]
    fn the_daemon_going_while_parked_forgets_the_wait() {
        let mut m = held_running();
        quit_clean(&mut m);
        m.step(Event::NameLost);
        m.step(Event::NameOwned);
        m.step(Event::Spawned { now_ms: 50_000 });
        assert_eq!(m.step(Event::Wanted), <[Action; 0]>::default());
    }

    #[test]
    fn nothing_runs_without_the_name() {
        let mut m = Machine::new();
        assert_eq!(m.step(Event::NameLost), <[Action; 0]>::default());
        assert!(!m.has_child());
    }

    #[test]
    fn the_name_appearing_starts_the_hud_once() {
        let mut m = Machine::new();
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
        assert_eq!(m.step(Event::NameOwned), <[Action; 0]>::default());
    }

    #[test]
    fn the_name_vanishing_terminates_then_kills_after_the_grace() {
        let mut m = running();
        assert_eq!(
            m.step(Event::NameLost),
            [Action::Terminate, Action::ArmKill(TERM_GRACE_MS)]
        );
        assert_eq!(m.step(Event::KillDue), [Action::Kill]);
        assert_eq!(
            m.step(Event::Exited {
                code: None,
                now_ms: 5000
            }),
            [Action::CancelKill]
        );
        assert!(!m.has_child());
    }

    #[test]
    fn a_hud_that_exits_on_term_is_not_respawned() {
        let mut m = running();
        m.step(Event::NameLost);
        let actions = m.step(Event::Exited {
            code: Some(0),
            now_ms: 10,
        });
        assert_eq!(actions, [Action::CancelKill]);
    }

    #[test]
    fn the_grace_is_configurable() {
        let mut m = Machine::new().with_grace(7);
        m.step(Event::NameOwned);
        m.step(Event::Spawned { now_ms: 0 });
        assert_eq!(
            m.step(Event::NameLost),
            [Action::Terminate, Action::ArmKill(7)]
        );
    }

    #[test]
    fn a_late_kill_timer_is_ignored() {
        let mut m = running();
        assert_eq!(m.step(Event::KillDue), <[Action; 0]>::default());
    }

    #[test]
    fn a_crash_backs_off_and_doubles() {
        let mut m = running();
        assert_eq!(crash(&mut m, 100), [Action::ArmRestart(500)]);
        assert_eq!(m.step(Event::RestartDue), [Action::Spawn]);
        m.step(Event::Spawned { now_ms: 600 });
        assert_eq!(crash(&mut m, 700), [Action::ArmRestart(1000)]);
        assert_eq!(m.step(Event::RestartDue), [Action::Spawn]);
        m.step(Event::Spawned { now_ms: 1700 });
        assert_eq!(crash(&mut m, 1800), [Action::ArmRestart(2000)]);
    }

    #[test]
    fn a_signal_death_counts_as_a_crash() {
        let mut m = running();
        let actions = m.step(Event::Exited {
            code: None,
            now_ms: 10,
        });
        assert_eq!(actions, [Action::ArmRestart(500)]);
    }

    #[test]
    fn backoff_is_capped() {
        let mut m = running();
        let mut delays = vec![];
        for i in 0..u64::from(RESTART_BUDGET) {
            if let [Action::ArmRestart(d)] = crash(&mut m, i).as_slice() {
                delays.push(*d);
            }
            m.step(Event::RestartDue);
            m.step(Event::Spawned { now_ms: i });
        }
        assert_eq!(delays, [500, 1000, 2000, 4000, 8000]);
        assert!(delays.iter().all(|d| *d <= MAX_BACKOFF_MS));
    }

    #[test]
    fn the_budget_runs_out_into_dormancy_logged_once() {
        let mut m = running();
        for i in 0..u64::from(RESTART_BUDGET) {
            assert!(matches!(
                crash(&mut m, i).as_slice(),
                [Action::ArmRestart(_)]
            ));
            m.step(Event::RestartDue);
            m.step(Event::Spawned { now_ms: i });
        }
        assert_eq!(
            crash(&mut m, 9),
            [Action::Unregister, Action::Log(Note::Dormant)]
        );
        // The name flapping does not restart a dormant HUD...
        assert_eq!(m.step(Event::NameOwned), <[Action; 0]>::default());
        assert!(!m.has_child());
    }

    #[test]
    fn a_new_daemon_lifetime_clears_dormancy() {
        let mut m = running();
        for i in 0..u64::from(RESTART_BUDGET) {
            crash(&mut m, i);
            m.step(Event::RestartDue);
            m.step(Event::Spawned { now_ms: i });
        }
        assert_eq!(
            crash(&mut m, 9),
            [Action::Unregister, Action::Log(Note::Dormant)]
        );
        m.step(Event::NameLost);
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
    }

    #[test]
    fn a_healthy_run_resets_the_tally() {
        let mut m = running();
        for i in 0..4u64 {
            crash(&mut m, i);
            m.step(Event::RestartDue);
            m.step(Event::Spawned { now_ms: i });
        }
        // Up for a minute, then a crash: failure number one again.
        assert_eq!(
            crash(&mut m, HEALTHY_UPTIME_MS + 3),
            [Action::ArmRestart(500)]
        );
    }

    #[test]
    fn just_under_healthy_does_not_reset() {
        let mut m = running();
        crash(&mut m, 1);
        m.step(Event::RestartDue);
        m.step(Event::Spawned { now_ms: 0 });
        assert_eq!(
            crash(&mut m, HEALTHY_UPTIME_MS - 1),
            [Action::ArmRestart(1000)]
        );
    }

    #[test]
    fn exit_78_stops_for_good_and_logs_once() {
        let mut m = running();
        let actions = m.step(Event::Exited {
            code: Some(EXIT_CANNOT_HOST),
            now_ms: 5,
        });
        assert_eq!(actions, [Action::Unregister, Action::Log(Note::CannotHost)]);
        m.step(Event::NameLost);
        assert_eq!(m.step(Event::NameOwned), <[Action; 0]>::default());
        assert!(!m.has_child());
    }

    #[test]
    fn exit_78_while_being_stopped_is_just_a_stop() {
        let mut m = running();
        m.step(Event::NameLost);
        let actions = m.step(Event::Exited {
            code: Some(EXIT_CANNOT_HOST),
            now_ms: 5,
        });
        assert_eq!(actions, [Action::CancelKill]);
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
    }

    #[test]
    fn the_name_vanishing_cancels_a_pending_restart() {
        let mut m = running();
        crash(&mut m, 1);
        assert_eq!(m.step(Event::NameLost), [Action::CancelRestart]);
        assert_eq!(m.step(Event::RestartDue), <[Action; 0]>::default());
    }

    #[test]
    fn a_stale_restart_timer_after_losing_the_name_spawns_nothing() {
        let mut m = running();
        crash(&mut m, 1);
        m.step(Event::NameLost);
        m.step(Event::NameOwned);
        // NameOwned spawned afresh (Child::None); a late RestartDue is moot.
        assert_eq!(m.step(Event::RestartDue), <[Action; 0]>::default());
    }

    #[test]
    fn the_name_returning_while_stopping_starts_a_fresh_hud_after_the_exit() {
        let mut m = running();
        m.step(Event::NameLost);
        assert_eq!(m.step(Event::NameOwned), [Action::Register]);
        let actions = m.step(Event::Exited {
            code: Some(0),
            now_ms: 7,
        });
        assert_eq!(actions, [Action::CancelKill, Action::Spawn]);
    }

    #[test]
    fn losing_the_name_again_while_stopping_cancels_the_restart_of_it() {
        let mut m = running();
        m.step(Event::NameLost);
        m.step(Event::NameOwned);
        assert_eq!(m.step(Event::NameLost), <[Action; 0]>::default());
        let actions = m.step(Event::Exited {
            code: Some(0),
            now_ms: 7,
        });
        assert_eq!(actions, [Action::CancelKill]);
    }

    #[test]
    fn a_failed_spawn_backs_off_like_a_crash() {
        let mut m = Machine::new();
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
        assert_eq!(
            m.step(Event::SpawnFailed { now_ms: 0 }),
            [Action::ArmRestart(500)]
        );
        assert_eq!(m.step(Event::RestartDue), [Action::Spawn]);
    }

    #[test]
    fn failed_spawns_run_out_into_dormancy_too() {
        let mut m = Machine::new();
        m.step(Event::NameOwned);
        for _ in 0..RESTART_BUDGET {
            assert!(matches!(
                m.step(Event::SpawnFailed { now_ms: 0 }).as_slice(),
                [Action::ArmRestart(_)]
            ));
            m.step(Event::RestartDue);
        }
        assert_eq!(
            m.step(Event::SpawnFailed { now_ms: 0 }),
            [Action::Unregister, Action::Log(Note::Dormant)]
        );
    }

    #[test]
    fn a_stray_exit_with_no_child_is_ignored() {
        let mut m = Machine::new();
        assert_eq!(
            m.step(Event::Exited {
                code: Some(1),
                now_ms: 0
            }),
            <[Action; 0]>::default()
        );
    }

    #[test]
    fn losing_the_name_twice_is_idempotent() {
        let mut m = running();
        m.step(Event::NameLost);
        assert_eq!(m.step(Event::NameLost), <[Action; 0]>::default());
    }

    #[test]
    fn the_name_appearing_registers_before_it_spawns() {
        let mut m = Machine::new();
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
    }

    #[test]
    fn exit_78_unregisters_and_a_later_daemon_is_not_registered_for() {
        let mut m = running();
        let actions = m.step(Event::Exited {
            code: Some(EXIT_CANNOT_HOST),
            now_ms: 5,
        });
        assert_eq!(actions, [Action::Unregister, Action::Log(Note::CannotHost)]);
        assert_eq!(m.step(Event::NameLost), <[Action; 0]>::default());
        assert_eq!(m.step(Event::NameOwned), <[Action; 0]>::default());
    }

    #[test]
    fn giving_up_unregisters() {
        let mut m = running();
        for i in 0..u64::from(RESTART_BUDGET) {
            crash(&mut m, i);
            m.step(Event::RestartDue);
            m.step(Event::Spawned { now_ms: i });
        }
        assert_eq!(
            crash(&mut m, 9),
            [Action::Unregister, Action::Log(Note::Dormant)]
        );
        // The registry died with the daemon; the next one is registered afresh.
        assert_eq!(m.step(Event::NameLost), <[Action; 0]>::default());
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
    }

    #[test]
    fn a_crash_keeps_the_registration_through_the_backoff() {
        let mut m = running();
        assert_eq!(crash(&mut m, 1), [Action::ArmRestart(500)]);
        assert_eq!(m.step(Event::RestartDue), [Action::Spawn]);
    }

    #[test]
    fn the_name_vanishing_needs_no_unregister() {
        let mut m = running();
        assert_eq!(
            m.step(Event::NameLost),
            [Action::Terminate, Action::ArmKill(TERM_GRACE_MS)]
        );
        m.step(Event::Exited {
            code: Some(0),
            now_ms: 1,
        });
        // A second daemon is registered with again.
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
    }

    #[test]
    fn shutdown_unregisters_while_the_daemon_lives() {
        let mut m = running();
        assert_eq!(
            m.step(Event::Shutdown),
            [
                Action::Unregister,
                Action::Terminate,
                Action::ArmKill(TERM_GRACE_MS)
            ]
        );
        let mut idle = Machine::new();
        assert_eq!(idle.step(Event::Shutdown), <[Action; 0]>::default());
    }

    #[test]
    fn a_display_that_comes_back_gets_its_hud_again() {
        let mut m = running();
        // The compositor died, and the HUD with it, before the host knew.
        crash(&mut m, 1);
        let gone = m.step(Event::Shutdown);
        assert!(gone.contains(&Action::Unregister), "{gone:?}");
        assert!(gone.contains(&Action::CancelRestart), "{gone:?}");
        assert_eq!(m.step(Event::RestartDue), <[Action; 0]>::default());
        // The daemon never went away: it is asked for again at once.
        assert_eq!(m.step(Event::NameOwned), [Action::Register, Action::Spawn]);
    }
}
