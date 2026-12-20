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
use tokio::time::MissedTickBehavior;

/// How often the mount is looked at: one stat.
const INTERVAL: Duration = Duration::from_secs(2);

/// Where the portal is mounted for a snap, whose `$XDG_RUNTIME_DIR` is a
/// folder in the user's. `None` unconfined: such a process sees the new mount.
pub fn path() -> Option<PathBuf> {
    std::env::var_os("SNAP")?;
    beside(Path::new(&std::env::var_os("XDG_RUNTIME_DIR")?))
}

fn beside(runtime: &Path) -> Option<PathBuf> {
    Some(runtime.parent()?.join("doc"))
}

/// Whether the mount at `path` died under this process. Needs a tokio
/// runtime; stops with the last receiver.
pub fn watch(path: PathBuf) -> watch::Receiver<bool> {
    let (dead, seen) = watch::channel(false);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(INTERVAL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut mount = Mount::default();
        while !dead.is_closed() {
            tick.tick().await;
            // A portal that hangs must not hold up a worker.
            let looked = path.clone();
            let looked = tokio::task::spawn_blocking(move || std::fs::metadata(looked).map(drop));
            let Ok(looked) = looked.await else { continue };
            let now = mount.died(&looked);
            if now && !*dead.borrow() {
                myna_core::info_log!("process", "the file portal's mount is dead: {path:?}");
            }
            dead.send_if_modified(|was| std::mem::replace(was, now) != now);
        }
    });
    seen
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
    fn the_mount_is_beside_the_snaps_own_folder() {
        assert_eq!(
            beside(Path::new("/run/user/7/snap.myna")).as_deref(),
            Some(Path::new("/run/user/7/doc"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_folder_that_stays_is_never_dead() {
        let mut dead = watch(std::env::temp_dir());
        let wait = dead.wait_for(|dead| *dead);
        assert!(tokio::time::timeout(INTERVAL * 5, wait).await.is_err());
    }
}
