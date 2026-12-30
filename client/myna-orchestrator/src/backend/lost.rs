//! Workaround for <https://bugs.launchpad.net/snapd/+bug/2175592>: remove it
//! once the snapd we require carries the fix.
//!
//! When snapd renumbers the mount names of a content plug with several slots
//! (a component installed in or removed from a connected slot snap, or a slot
//! disconnected), it detaches the plug's mounts from the processes already
//! running and mounts them again only where a new process can see them. So a
//! process that lost a share watches for it, and once the shares have stayed
//! as they are for a while asks to be replaced.
//!
//! Snapd's `AppArmor` profile denies the daemon `/proc/self/mountinfo`, so the
//! shares themselves are looked at: a detached one is gone, or its path is
//! another directory, the empty mount point under it. A provider that stops
//! or empties its share leaves the directory the same.
//!
//! Only a share this process saw filled counts: what it started without is no
//! reason to leave, so a restart cannot loop.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

/// How often the shares are looked at while something is happening: a
/// directory listing and a stat each.
pub const INTERVAL: Duration = Duration::from_secs(2);

/// How often they are looked at when nothing has happened for [`HOLD`]: an
/// idle process makes one wake-up in this, not in [`INTERVAL`].
pub const IDLE_INTERVAL: Duration = Duration::from_secs(30);

/// How long after a change, or a poke, the quick pace stays.
pub const HOLD: Duration = Duration::from_secs(30);

/// What makes a watcher look again: a press (the count of pokes changes) and
/// a session beginning or ending (`active` changes).
#[derive(Debug, Clone)]
pub struct Cues {
    pub pokes: watch::Receiver<u64>,
    pub active: watch::Receiver<bool>,
}

impl Cues {
    pub fn new(pokes: watch::Receiver<u64>, active: watch::Receiver<bool>) -> Self {
        Self { pokes, active }
    }

    /// Cues that never fire.
    pub fn never() -> Self {
        Self {
            pokes: watch::channel(0).1,
            active: watch::channel(false).1,
        }
    }

    /// Whether a session is under way.
    pub fn session(&self) -> bool {
        *self.active.borrow()
    }

    /// Resolves at the next change of either; never if neither can again.
    pub async fn changed(&mut self) {
        let (mut pokes_over, mut active_over) = (false, false);
        loop {
            tokio::select! {
                pressed = self.pokes.changed(), if !pokes_over => match pressed {
                    Ok(()) => return,
                    Err(_) => pokes_over = true,
                },
                moved = self.active.changed(), if !active_over => match moved {
                    Ok(()) => return,
                    Err(_) => active_over = true,
                },
                else => std::future::pending().await,
            }
        }
    }
}

/// How a watcher paces its looks: quick during a session, and from a change,
/// a poke or a session's end for [`HOLD`], then slow.
#[derive(Debug)]
pub struct Pace {
    stirred: Instant,
}

impl Pace {
    /// Quick to begin with: a process that has just started looks for [`HOLD`].
    pub fn new() -> Self {
        Self {
            stirred: Instant::now(),
        }
    }

    /// Something happened: look quickly for [`HOLD`] more.
    pub fn stir(&mut self) {
        self.stirred = Instant::now();
    }

    /// The wait before the next look: `quick` during a session (`session`)
    /// and while stirred.
    pub fn wait(&self, quick: Duration, session: bool) -> Duration {
        if session || self.stirred.elapsed() < HOLD {
            quick
        } else {
            IDLE_INTERVAL
        }
    }
}

impl Default for Pace {
    fn default() -> Self {
        Self::new()
    }
}

/// How long the shares must stay as they are before a loss counts. A new
/// process must not start between snapd's unmount and its mount.
pub const SETTLE: Duration = Duration::from_secs(5);

/// Whether a share under `dir` that this process saw filled is no longer the
/// directory it was. True only after [`SETTLE`]; false again if every one
/// comes back. A press or a session's start or end looks again at once and
/// quickly for a while, and a session is looked at quickly throughout. Needs a tokio runtime; stops with the last receiver.
pub fn watch(dirs: &[PathBuf], cues: &Cues) -> watch::Receiver<bool> {
    let (lost, seen) = watch::channel(false);
    tokio::spawn(follow(dirs.to_vec(), cues.clone(), lost));
    seen
}

async fn follow(dirs: Vec<PathBuf>, mut cues: Cues, lost: watch::Sender<bool>) {
    let mut pace = Pace::new();
    // The directory each share was when it was last seen filled.
    let mut held: BTreeMap<PathBuf, Id> = BTreeMap::new();
    let mut prev = BTreeMap::new();
    let mut unchanged_since = Instant::now();
    while !lost.is_closed() {
        tokio::select! {
            () = myna_clock::sleep(pace.wait(INTERVAL, cues.session())) => {}
            () = cues.changed() => pace.stir(),
        }
        let Ok(now) = look_all(&dirs) else { continue };
        for (path, share) in &now {
            if share.filled {
                held.insert(path.clone(), share.id);
            }
        }
        let gone: Vec<&PathBuf> = held
            .iter()
            .filter(|(path, id)| !now.get(*path).is_some_and(|share| share.is_still(**id)))
            .map(|(path, _)| path)
            .collect();
        let changed = now != prev;
        if changed {
            unchanged_since = Instant::now();
            pace.stir();
        }
        let settled = !gone.is_empty() && unchanged_since.elapsed() >= SETTLE;
        if settled && !*lost.borrow() {
            myna_core::info_log!("backend", "unmounted from this process: {gone:?}");
        }
        // A change takes a loss back until it has settled too.
        lost.send_if_modified(|was| std::mem::replace(was, settled) != settled);
        prev = now;
    }
}

/// Which directory a path names: device and inode.
type Id = (u64, u64);

/// One share as it looks now.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Look {
    id: Id,
    filled: bool,
}

impl Look {
    /// Whether this is still the directory that was filled as `held`.
    fn is_still(&self, held: Id) -> bool {
        self.filled || self.id == held
    }
}

fn look_all(dirs: &[PathBuf]) -> io::Result<BTreeMap<PathBuf, Look>> {
    let mut all = BTreeMap::new();
    for dir in dirs {
        all.extend(look(dir)?);
    }
    Ok(all)
}

/// Every share under `dir`. A missing `dir` has none; one that cannot be
/// read, or a share that cannot, says nothing.
fn look(dir: &Path) -> io::Result<BTreeMap<PathBuf, Look>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e),
    };
    let mut shares = BTreeMap::new();
    for entry in entries {
        let path = entry?.path();
        let metadata = std::fs::metadata(&path)?;
        if metadata.is_dir() {
            let filled = std::fs::read_dir(&path)?.next().is_some();
            let id = (metadata.dev(), metadata.ino());
            shares.insert(path, Look { id, filled });
        }
    }
    Ok(shares)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A backend directory on disk. snapd's detach is reproduced as the
    /// daemon sees it: the path names another, empty directory, while the
    /// share's own lives on elsewhere.
    struct Backend {
        root: PathBuf,
    }

    impl Backend {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("myna-lost-{}-{name}", std::process::id()));
            drop(std::fs::remove_dir_all(&root));
            std::fs::create_dir_all(root.join("backend")).expect("backend");
            Self { root }
        }

        fn dir(&self) -> PathBuf {
            self.root.join("backend")
        }

        fn mount(&self, share: &str) {
            let path = self.dir().join(share);
            std::fs::create_dir_all(&path).expect("share");
            std::fs::write(path.join("provider.env"), "SNAP_NAME=x\n").expect("env");
        }

        /// The share's path now names the bare mount point.
        fn detach(&self, share: &str) {
            let aside = self.root.join(format!("aside-{share}"));
            drop(std::fs::remove_dir_all(&aside));
            std::fs::rename(self.dir().join(share), aside).expect("aside");
            std::fs::create_dir(self.dir().join(share)).expect("mount point");
        }

        fn attach(&self, share: &str) {
            std::fs::remove_dir(self.dir().join(share)).expect("mount point");
            std::fs::rename(
                self.root.join(format!("aside-{share}")),
                self.dir().join(share),
            )
            .expect("back");
        }

        fn empty(&self, share: &str) {
            std::fs::remove_file(self.dir().join(share).join("provider.env")).expect("env");
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.root));
        }
    }

    /// Long enough for the watcher to have looked at what the test just did.
    async fn looked() {
        myna_clock::sleep(INTERVAL + Duration::from_millis(1)).await;
    }

    async fn lost_within(lost: &mut watch::Receiver<bool>, within: Duration) -> bool {
        myna_clock::timeout(within, lost.wait_for(|lost| *lost))
            .await
            .is_ok()
    }

    const LONG: Duration = Duration::from_secs(600);

    #[tokio::test(start_paused = true)]
    async fn a_detached_share_is_reported_once_settled() {
        let backend = Backend::new("detach");
        backend.mount("provider");
        backend.mount("provider-2");
        let mut lost = watch(&[backend.dir()], &quiet());
        looked().await;
        backend.detach("provider");
        assert!(!lost_within(&mut lost, SETTLE).await, "not settled yet");
        assert!(lost_within(&mut lost, INTERVAL * 2).await);
    }

    #[tokio::test(start_paused = true)]
    async fn a_removed_share_is_lost() {
        let backend = Backend::new("removed");
        backend.mount("provider");
        let mut lost = watch(&[backend.dir()], &quiet());
        looked().await;
        std::fs::remove_dir_all(backend.dir().join("provider")).expect("disconnect");
        assert!(lost_within(&mut lost, LONG).await);
    }

    #[tokio::test(start_paused = true)]
    async fn a_share_filled_after_the_start_counts_once_lost() {
        let backend = Backend::new("late");
        std::fs::create_dir_all(backend.dir().join("provider")).expect("mounted, empty");
        let mut lost = watch(&[backend.dir()], &quiet());
        looked().await;
        backend.mount("provider");
        looked().await;
        backend.detach("provider");
        assert!(lost_within(&mut lost, LONG).await);
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_process_started_without_is_no_loss() {
        let backend = Backend::new("never");
        std::fs::create_dir_all(backend.dir().join("provider")).expect("never mounted");
        let mut lost = watch(&[backend.dir()], &quiet());
        looked().await;
        std::fs::remove_dir(backend.dir().join("provider")).expect("disconnect");
        looked().await;
        backend.mount("provider-2");
        assert!(!lost_within(&mut lost, LONG).await);
    }

    /// A provider stopping or rewriting its share keeps the directory.
    #[tokio::test(start_paused = true)]
    async fn a_share_its_provider_empties_is_no_loss() {
        let backend = Backend::new("emptied");
        backend.mount("provider");
        let mut lost = watch(&[backend.dir()], &quiet());
        looked().await;
        backend.empty("provider");
        assert!(!lost_within(&mut lost, LONG).await);
    }

    /// A process in the namespace snapd edits sees the share come back.
    #[tokio::test(start_paused = true)]
    async fn a_share_that_comes_back_is_not_lost() {
        let backend = Backend::new("back");
        backend.mount("provider");
        let mut lost = watch(&[backend.dir()], &quiet());
        looked().await;
        backend.detach("provider");
        looked().await;
        backend.attach("provider");
        assert!(!lost_within(&mut lost, LONG).await);
        backend.detach("provider");
        assert!(lost_within(&mut lost, LONG).await);
        backend.attach("provider");
        looked().await;
        assert!(!*lost.borrow(), "taken back");
    }

    #[tokio::test(start_paused = true)]
    async fn every_further_change_of_the_shares_starts_the_wait_again() {
        let backend = Backend::new("churn");
        backend.mount("provider");
        backend.mount("provider-2");
        let mut lost = watch(&[backend.dir()], &quiet());
        looked().await;
        backend.detach("provider");
        myna_clock::sleep(SETTLE.saturating_sub(Duration::from_secs(1))).await;
        backend.detach("provider-2");
        assert!(!lost_within(&mut lost, SETTLE).await);
        assert!(lost_within(&mut lost, INTERVAL * 2).await);
    }

    /// Before the first connection there is no directory at all; losing the
    /// last one may take it away.
    #[tokio::test(start_paused = true)]
    async fn a_backend_directory_may_be_missing() {
        let backend = Backend::new("missing");
        std::fs::remove_dir(backend.dir()).expect("none yet");
        let mut lost = watch(&[backend.dir()], &quiet());
        assert!(!lost_within(&mut lost, LONG).await);
        backend.mount("provider");
        looked().await;
        std::fs::remove_dir_all(backend.dir()).expect("gone");
        assert!(lost_within(&mut lost, LONG).await);
    }

    /// Pokes and sessions that never come.
    fn quiet() -> Cues {
        Cues::never()
    }

    #[tokio::test(start_paused = true)]
    async fn the_pace_is_quick_for_a_while_after_anything_then_slow() {
        let mut pace = Pace::new();
        assert_eq!(pace.wait(INTERVAL, false), INTERVAL);
        myna_clock::sleep(HOLD + Duration::from_secs(1)).await;
        assert_eq!(pace.wait(INTERVAL, false), IDLE_INTERVAL);
        assert_eq!(pace.wait(INTERVAL, true), INTERVAL, "a session");
        pace.stir();
        assert_eq!(pace.wait(INTERVAL, false), INTERVAL);
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_process_looks_at_the_shares_once_in_thirty_seconds() {
        let backend = Backend::new("idle-pace");
        backend.mount("provider");
        let mut lost = watch(&[backend.dir()], &quiet());
        myna_clock::sleep(HOLD + Duration::from_secs(5)).await;
        backend.detach("provider");
        assert!(
            !lost_within(&mut lost, Duration::from_secs(20)).await,
            "nobody looked yet"
        );
        assert!(lost_within(&mut lost, LONG).await);
    }

    #[tokio::test(start_paused = true)]
    async fn a_press_looks_at_once_and_quickly_even_when_idle() {
        let backend = Backend::new("poked");
        backend.mount("provider");
        let (poke, pokes) = watch::channel(0_u64);
        let mut lost = watch(
            &[backend.dir()],
            &Cues {
                pokes,
                ..Cues::never()
            },
        );
        myna_clock::sleep(HOLD + Duration::from_secs(1)).await;
        backend.detach("provider");
        poke.send_modify(|n| *n += 1);
        assert!(
            lost_within(&mut lost, SETTLE + INTERVAL * 2).await,
            "noticed within the settling time, not the idle pace"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_of_sixty_seconds_is_looked_at_every_two_seconds_throughout() {
        let backend = Backend::new("session");
        backend.mount("provider");
        let (active, session) = watch::channel(false);
        let mut lost = watch(
            &[backend.dir()],
            &Cues {
                active: session,
                ..Cues::never()
            },
        );
        myna_clock::sleep(HOLD + Duration::from_secs(1)).await;
        active.send_replace(true);
        myna_clock::sleep(Duration::from_secs(55)).await;
        backend.detach("provider");
        assert!(
            lost_within(&mut lost, SETTLE + INTERVAL * 2).await,
            "55 s into a session the loss is seen within the settling time"
        );
    }
}
