//! The daemon stepping aside for a held refresh (#38). snapd waits for every
//! cgroup of the snap to end before it tries a held refresh again, services
//! included, so once the HUD and the captions window have quit the daemon
//! is the last thing in the way. While nothing is going on the host stops
//! it, and the refresh lands and snapd starts it on the new revision. The
//! host never leaves a person without a daemon: it starts it again when the
//! hold is let go without a refresh, and when the refresh does not come.

use std::path::{Path, PathBuf};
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

/// The user manager's cgroup for a runtime dir, where `snap run` puts an
/// app's scope.
#[must_use]
pub fn user_cgroup(runtime_dir: &str) -> Option<PathBuf> {
    let uid = runtime_dir.strip_prefix("/run/user/")?;
    Some(PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service"
    )))
}

/// Whether any app or service of the snap other than the daemon has
/// processes in `root`: a `myna` command in a terminal, a Settings helper.
/// Stopping the daemon would not let the refresh through while one runs, so
/// the host leaves it be.
#[must_use]
pub fn others_alive(root: &Path) -> bool {
    fn walk(dir: &Path, depth: u32) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("snap.myna.") && name != UNIT {
                match std::fs::read_to_string(path.join("cgroup.procs")) {
                    Ok(procs) if !procs.trim().is_empty() => return true,
                    Ok(_) | Err(_) => {}
                }
            }
            if depth > 0 && walk(&path, depth - 1) {
                return true;
            }
        }
        false
    }
    walk(root, 4)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Others {
    Absent,
    Running,
}

impl Others {
    #[must_use]
    pub fn look(held: bool) -> Self {
        let root = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .and_then(|dir| user_cgroup(&dir));
        if held && root.is_some_and(|r| others_alive(&r)) {
            Self::Running
        } else {
            Self::Absent
        }
    }
}

/// One supervisor's part of the picture.
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    /// Its daemon is the snap's.
    pub snap: bool,
    /// Its child quit for lack of work and waits.
    pub parked: bool,
    pub daemon_up: bool,
}

/// What the supervisors together say, with another app's look at the cgroups.
#[must_use]
pub fn input(seen: &[Seen], held: bool, others: Others) -> Input {
    Input {
        held: held && seen.iter().all(|s| s.snap),
        children_gone: !seen.is_empty() && seen.iter().all(|s| s.parked),
        daemon_up: seen.iter().any(|s| s.daemon_up),
        others,
    }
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
    /// Whether another app of the snap runs, which would keep the refresh
    /// held with the daemon gone.
    pub others: Others,
}

#[derive(Debug)]
pub struct Yield {
    phase: Phase,
    /// What snapd last said, for a decision between two polls.
    held: bool,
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
            held: false,
        }
    }

    /// Note what snapd just said of the refresh.
    pub const fn heard(&mut self, held: bool) {
        self.held = held;
    }

    /// What snapd last said.
    #[must_use]
    pub const fn last_held(&self) -> bool {
        self.held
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
                if input.held
                    && input.children_gone
                    && input.daemon_up
                    && input.others == Others::Absent
                {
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
            others: Others::Absent,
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
                others: Others::Absent,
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
    fn another_app_of_the_snap_keeps_the_daemon_where_it_is() {
        let mut y = Yield::new();
        let other = Input {
            others: Others::Running,
            ..held()
        };
        assert_eq!(y.decide(s(10), other), None);
        assert!(!y.aside());
        assert_eq!(
            y.decide(s(15), held()),
            Some(Do::Stop),
            "gone at the next look"
        );
    }

    #[test]
    fn the_children_must_all_be_parked_and_the_snap_the_daemon_is() {
        let seen = |snap, parked, daemon_up| Seen {
            snap,
            parked,
            daemon_up,
        };
        let none = Others::Absent;
        assert!(!input(&[], true, none).children_gone, "nothing supervised");
        let both = [seen(true, true, true), seen(true, true, true)];
        assert!(input(&both, true, none).children_gone);
        assert!(input(&both, true, none).held);
        let one = [seen(true, true, true), seen(true, false, true)];
        assert!(!input(&one, true, none).children_gone, "one still up");
        let native = [seen(false, true, true), seen(true, true, true)];
        assert!(!input(&native, true, none).held, "not the snap's daemon");
        assert!(!input(&[seen(true, true, false)], true, none).daemon_up);
        assert!(!input(&both, false, none).held);
    }

    #[test]
    fn what_snapd_last_said_is_kept_between_polls() {
        let mut y = Yield::new();
        assert!(!y.last_held());
        y.heard(true);
        assert!(y.last_held());
        y.heard(false);
        assert!(!y.last_held());
    }

    #[test]
    fn the_cgroup_is_the_user_managers() {
        assert_eq!(
            user_cgroup("/run/user/1000").unwrap().to_str(),
            Some("/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service")
        );
        assert_eq!(user_cgroup("/tmp/x"), None);
        assert_eq!(Others::look(false), Others::Absent);
    }

    #[test]
    fn a_scope_with_processes_is_another_app_alive() {
        let root = std::env::temp_dir().join(format!("myna-cg-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        let app = root.join("app.slice");
        let cgroup = |name: &str, procs: &str| -> std::io::Result<()> {
            let dir = app.join(name);
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("cgroup.procs"), procs)
        };
        cgroup(UNIT, "100\n").unwrap();
        cgroup("snap.myna.hud-1.scope", "").unwrap();
        cgroup("snap.other.thing.service", "5\n").unwrap();
        assert!(
            !others_alive(&root),
            "the daemon, an empty scope, another snap"
        );
        cgroup("snap.myna.myna-9.scope", "200\n").unwrap();
        assert!(others_alive(&root), "a myna command with a process");
        drop(std::fs::remove_dir_all(&root));
        assert!(!others_alive(&root), "no such tree");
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
