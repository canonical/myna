//! The document portal's mount, where the files the user picked are.
//!
//! A snap's process keeps the mount it started with. When the portal starts
//! again (a logout with the user's services still running), that mount is
//! dead and the new one is hidden under it: every picked file fails with
//! `ENOTCONN` until the process is replaced.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::watch;

/// How often the mount is looked at while something is happening: two
/// stats. When nothing has been for a while, see
/// `myna_orchestrator::backend::lost::Pace`.
const INTERVAL: Duration = Duration::from_secs(2);

/// Where the portal is mounted for a process that keeps its first mount, as
/// its packaging says. `None` unconfined: such a process sees the new mount.
pub fn path() -> Option<PathBuf> {
    crate::adapters::portal_mount(crate::adapters::current())
}

/// Whether the mount at `path` died under this process. Needs a tokio
/// runtime; stops with the last receiver. A press or a session's start or
/// end looks again at once.
pub fn watch(
    path: PathBuf,
    cues: &myna_orchestrator::backend::lost::Cues,
) -> watch::Receiver<bool> {
    let (dead, seen) = watch::channel(false);
    let mut cues = cues.clone();
    tokio::spawn(async move {
        let mut pace = myna_orchestrator::backend::lost::Pace::new();
        let mut mount = Mount::default();
        let mut round = 0_u64;
        while !dead.is_closed() {
            tokio::select! {
                () = myna_clock::sleep(pace.wait(INTERVAL, cues.session())) => {}
                () = cues.changed() => pace.stir(),
            }
            round += 1;
            // A portal that hangs must not hold up a worker.
            let looked = path.clone();
            let looked = tokio::task::spawn_blocking(move || look(&looked, round));
            let Ok(looked) = looked.await else { continue };
            let now = mount.died(&looked);
            if now != *dead.borrow() {
                pace.stir();
            }
            if now && !*dead.borrow() {
                myna_core::info_log!("process", "the file portal's mount is dead: {path:?}");
            }
            dead.send_if_modified(|was| std::mem::replace(was, now) != now);
        }
    });
    seen
}

/// Whether the portal answers under `mount`. The mount's own directory is
/// served from the kernel's cache for about half a minute after the portal
/// went away, while a file picked since is refused at once; so it asks for
/// a name nobody has asked for before, `round` being new each time: a live
/// portal says it is not there, a dead one is not connected. That the mount
/// point itself is gone (`NotFound`) is told apart by looking at it.
fn look(mount: &Path, round: u64) -> io::Result<()> {
    match std::fs::metadata(mount.join(format!("myna-alive-{round}")).join("x")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::metadata(mount).map(drop),
        other => other.map(drop),
    }
}

/// Only a mount this process saw alive can die: one that is dead from the
/// start would be so for the next process too, and restarting would loop.
#[derive(Default)]
struct Mount {
    alive: bool,
}

impl Mount {
    fn died(&mut self, looked: &io::Result<()>) -> bool {
        self.alive |= looked.is_ok();
        self.alive
            && looked
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotConnected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENOTCONN: i32 = 107;

    fn dead() -> io::Result<()> {
        Err(io::Error::from_raw_os_error(ENOTCONN))
    }

    #[test]
    fn a_mount_that_was_alive_dies_once_it_is_disconnected() {
        let mut mount = Mount::default();
        assert!(!mount.died(&Ok(())));
        assert!(
            !mount.died(&Err(io::ErrorKind::NotFound.into())),
            "unmounted"
        );
        assert!(mount.died(&dead()));
        assert!(!mount.died(&Ok(())), "back");
    }

    #[test]
    fn a_mount_dead_from_the_start_is_no_reason_to_restart() {
        let mut mount = Mount::default();
        assert!(!mount.died(&dead()));
        assert!(!mount.died(&dead()));
    }

    #[test]
    fn a_portal_that_answers_is_alive_even_for_a_name_it_does_not_have() {
        let dir = std::env::temp_dir();
        assert!(look(&dir, 1).is_ok());
        assert!(look(&dir, 2).is_ok());
    }

    #[test]
    fn a_mount_point_that_is_gone_is_not_found() {
        let gone = std::env::temp_dir().join("myna-no-such-mount");
        assert_eq!(look(&gone, 1).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test(start_paused = true)]
    async fn a_folder_that_stays_is_never_dead() {
        let mut dead = watch(
            std::env::temp_dir(),
            &myna_orchestrator::backend::lost::Cues::never(),
        );
        let wait = dead.wait_for(|dead| *dead);
        assert!(myna_clock::timeout(INTERVAL * 5, wait).await.is_err());
    }
}
