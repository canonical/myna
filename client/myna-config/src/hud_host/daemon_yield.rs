//! The daemon stepping aside for a held refresh (#38). snapd waits for every
//! cgroup of the snap to end before it tries a held refresh again, services
//! included, so once the HUD and the captions window have quit the daemon
//! is the last thing in the way. While nothing is going on the host stops
//! it, and the refresh lands and snapd starts it on the new revision. The
//! host never leaves a person without a daemon: it starts it again when the
//! hold is let go without a refresh, and when the refresh does not come.

use std::time::Duration;

/// The daemon's user unit.
pub const UNIT: &str = "snap.myna.myna.service";

/// After the hold is gone, how long snapd has to start the daemon on the new
/// revision before the host starts it.
pub const GRACE: Duration = Duration::from_secs(20);
/// How long a held refresh may take to land once the daemon has stepped
/// aside, before the host starts it again.
pub const STUCK: Duration = Duration::from_secs(120);
/// How long the host leaves the daemon alone after a refresh did not come.
pub const COOL: Duration = Duration::from_secs(30 * 60);
/// How often the host asks snapd while the daemon is stepped aside.
pub const FAST_POLL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Resident,
    /// Stopped at `since`; `released` is when the hold was first seen gone.
    Aside {
        since: Duration,
        released: Option<Duration>,
    },
    Cooling {
        until: Duration,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    Stop,
    Start,
}

/// What the host knows when it asks.
#[derive(Clone, Copy, Debug)]
pub struct Input {
    /// snapd holds a refresh of the snap back.
    pub held: bool,
    /// The HUD and the captions window have quit for lack of work.
    pub children_gone: bool,
    /// The daemon owns its bus name.
    pub daemon_up: bool,
}

#[derive(Debug)]
pub struct Yield {
    phase: Phase,
}

impl Default for Yield {
    fn default() -> Self {
        Self::new()
    }
}

impl Yield {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            phase: Phase::Resident,
        }
    }

    /// Whether the daemon is stopped by the host, so the host asks snapd often.
    #[must_use]
    pub const fn aside(&self) -> bool {
        matches!(self.phase, Phase::Aside { .. })
    }

    /// Take back a `Stop` the host did not carry out.
    pub const fn cancel(&mut self) {
        self.phase = Phase::Resident;
    }

    /// What to do now, `now` counted from any fixed start.
    pub fn decide(&mut self, now: Duration, input: Input) -> Option<Do> {
        match self.phase {
            Phase::Resident => {
                if input.held && input.children_gone && input.daemon_up {
                    self.phase = Phase::Aside {
                        since: now,
                        released: None,
                    };
                    return Some(Do::Stop);
                }
                None
            }
            Phase::Aside { since, released } => {
                if input.daemon_up {
                    self.phase = Phase::Resident;
                    return None;
                }
                let released = if input.held {
                    None
                } else {
                    released.or(Some(now))
                };
                self.phase = Phase::Aside { since, released };
                if released.is_some_and(|at| now.saturating_sub(at) >= GRACE) {
                    self.phase = Phase::Resident;
                    return Some(Do::Start);
                }
                if input.held && now.saturating_sub(since) >= STUCK {
                    self.phase = Phase::Cooling { until: now + COOL };
                    return Some(Do::Start);
                }
                None
            }
            Phase::Cooling { until } => {
                if now >= until {
                    self.phase = Phase::Resident;
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn held() -> Input {
        Input {
            held: true,
            children_gone: true,
            daemon_up: true,
        }
    }

    #[test]
    fn nothing_held_leaves_the_daemon_alone() {
        let mut y = Yield::new();
        for held in [false, true] {
            let input = Input {
                held,
                children_gone: !held,
                daemon_up: true,
            };
            assert_eq!(y.decide(s(1), input), None);
        }
        let busy = Input {
            children_gone: false,
            ..held()
        };
        assert_eq!(y.decide(s(2), busy), None, "a pill or captions still up");
        assert!(!y.aside());
    }

    #[test]
    fn a_held_refresh_with_nothing_going_on_stops_the_daemon_once() {
        let mut y = Yield::new();
        assert_eq!(y.decide(s(10), held()), Some(Do::Stop));
        assert!(y.aside());
        let down = Input {
            daemon_up: false,
            ..held()
        };
        assert_eq!(y.decide(s(15), down), None, "not stopped again");
    }

    #[test]
    fn the_daemon_coming_back_ends_the_wait() {
        let mut y = Yield::new();
        y.decide(s(10), held());
        assert_eq!(y.decide(s(14), held()), None);
        assert!(!y.aside(), "back on the new revision");
        assert_eq!(
            y.decide(s(15), held()),
            Some(Do::Stop),
            "free to step aside again"
        );
    }

    #[test]
    fn a_hold_let_go_without_a_refresh_starts_the_daemon_after_the_grace() {
        let mut y = Yield::new();
        y.decide(s(10), held());
        let gone = Input {
            held: false,
            daemon_up: false,
            ..held()
        };
        assert_eq!(y.decide(s(20), gone), None);
        assert_eq!(y.decide(s(39), gone), None, "snapd may be starting it");
        assert_eq!(y.decide(s(40), gone), Some(Do::Start));
        assert!(!y.aside());
    }

    #[test]
    fn a_hold_that_comes_back_restarts_the_grace() {
        let mut y = Yield::new();
        y.decide(s(10), held());
        let gone = Input {
            held: false,
            daemon_up: false,
            ..held()
        };
        let again = Input {
            daemon_up: false,
            ..held()
        };
        assert_eq!(y.decide(s(20), gone), None);
        assert_eq!(y.decide(s(30), again), None);
        assert_eq!(y.decide(s(45), gone), None, "counted from the new release");
        assert_eq!(y.decide(s(65), gone), Some(Do::Start));
    }

    #[test]
    fn a_refresh_that_never_comes_gets_the_daemon_back_and_a_long_rest() {
        let mut y = Yield::new();
        y.decide(s(10), held());
        let down = Input {
            daemon_up: false,
            ..held()
        };
        assert_eq!(y.decide(s(129), down), None);
        assert_eq!(y.decide(s(130), down), Some(Do::Start));
        assert_eq!(y.decide(s(200), held()), None, "resting");
        assert_eq!(
            y.decide(s(130 + 30 * 60), held()),
            None,
            "the rest ends here"
        );
        assert_eq!(y.decide(s(131 + 30 * 60), held()), Some(Do::Stop));
    }
}
