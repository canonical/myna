//! `ControlTrigger` — activation by pokes, each one a toggle: first = `Press`
//! (start), next = `Release` (stop).
//!
//! Three things poke it. The desktop's `GlobalShortcuts` portal delivers a
//! press ([`super::portal`]), the daemon's `com.canonical.Myna.Dictation.Toggle`
//! method is called over D-Bus ([`Poke`]), and `myna-desktop --toggle`
//! (`/snap/bin/myna.toggle`) connects to a Unix control socket ([`listen`]),
//! which shortcuts older Myna Settings wrote still run. All feed one channel,
//! so they share one press/release parity; every poke still tells the text
//! input backend the activation continues ([`ControlTrigger::hear`]).
//!
//! A shortcut's command (the socket, or `Toggle` over D-Bus) cannot tell a
//! held key's repeats from presses: the desktop runs it again for each, and
//! none sees the release. So a poke close after another is folded as a repeat
//! ([`REPEAT_QUIET`]), which reads a press made within 0.8 s of the poke
//! before as that poke's repeat. The portal has `Deactivated` and no repeats:
//! its pokes are single presses ([`Poke::press`]), each a toggle at once.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::{Trigger, TriggerEdge};
use crate::inject::Activation;
use myna_platform_linux::bind::bind_retrying;

/// The default control-socket path (`$XDG_RUNTIME_DIR/myna-desktop.sock`,
/// else `/tmp`). Under snap confinement `$XDG_RUNTIME_DIR` is already
/// snap-scoped (`/run/user/<uid>/snap.<instance>`) and writable, so the same
/// filename works unchanged — a plain `$XDG_RUNTIME_DIR/myna-desktop.sock`
/// would only break for a *confined* process with an unscoped runtime dir,
/// which snapd never produces.
pub fn default_socket_path() -> PathBuf {
    let dir =
        std::env::var_os("XDG_RUNTIME_DIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    dir.join("myna-desktop.sock")
}

/// Pokes queued beyond this are hotkey spam and dropped.
const BACKLOG: usize = 8;
/// A held key repeats: X11 makes xfsettingsd run the shortcut's command again
/// after the repeat delay (500 ms on Xubuntu, 660 ms in a bare X server), then
/// every 50 ms, and GNOME every 30 ms. The first repeat was measured reaching
/// the daemon 574 ms after the press. A poke within this of the one before may
/// be a repeat; the margin covers a slower command start.
pub const REPEAT_QUIET: Duration = Duration::from_millis(800);
/// A poke within [`REPEAT_QUIET`] is a repeat when another follows it within
/// this, as repeats do and a second press does not. Consecutive repeats were
/// measured up to 93 ms apart.
pub const REPEAT_FOLLOW: Duration = Duration::from_millis(200);
/// Inside a repeat stream, a poke this soon after the one before is its next
/// repeat: a stalled machine delays the last repeat of a hold well past
/// [`REPEAT_FOLLOW`], and read as a press it stops the dictation the hold
/// started. Nobody presses again this soon after letting go.
pub const REPEAT_STREAM_FOLLOW: Duration = Duration::from_millis(400);
/// No key repeat delay is shorter: a poke this soon after the one before is a
/// second press, never the first repeat.
const REPEAT_DELAY_MIN: Duration = Duration::from_millis(400);
/// A busy machine delays a held key's repeats: the first came 494 ms after the
/// press and the second 549 ms after that. A poke after [`REPEAT_DELAY_MIN`]
/// waits this long for a second repeat. A real second press that soon after the
/// first is decided this much later than [`REPEAT_FOLLOW`].
pub const REPEAT_FOLLOW_LATE: Duration = Duration::from_millis(700);

/// A [`Trigger`] that yields one edge per press, alternating
/// `Press`/`Release`, and none for a held key's repeats.
#[derive(Debug)]
pub struct ControlTrigger {
    poke: Poke,
    rx: mpsc::Receiver<Arrival>,
    pressed: bool,
    /// Within `quiet` of the poke before it: a press unless another follows
    /// within [`REPEAT_FOLLOW`] ([`REPEAT_FOLLOW_LATE`] after a repeat delay). Kept here, not in a future, so a `next_edge`
    /// dropped while it waits loses nothing.
    candidate: Option<Arrival>,
    /// Read while deciding a candidate, and not one of its repeats.
    later: Option<Arrival>,
    /// A repeat stream is under way: pokes within [`REPEAT_FOLLOW`] of the
    /// one before are dropped.
    streaming: bool,
    quiet: Duration,
}

/// One poke, stamped as it arrived, since the controller may not read it for
/// a second.
#[derive(Clone, Copy, Debug)]
struct Arrival {
    at: Instant,
    /// Since the poke before, including one the full backlog dropped.
    gap: Option<Duration>,
}

impl Arrival {
    /// How long a repeat may take to follow this poke.
    fn follow(&self) -> Duration {
        if self.gap.is_some_and(|gap| gap >= REPEAT_DELAY_MIN) {
            REPEAT_FOLLOW_LATE
        } else {
            REPEAT_FOLLOW
        }
    }
}

/// Pokes a [`ControlTrigger`]: what the served `Toggle` method holds.
#[derive(Debug, Clone)]
pub struct Poke {
    tx: mpsc::Sender<Arrival>,
    /// When the poke before came, and whether it was a single press.
    last: Arc<Mutex<Option<(Instant, bool)>>>,
    /// Told of every poke, set once the backend exists ([`ControlTrigger::hear`]).
    activation: Arc<Mutex<Activation>>,
    requested: Requested,
    /// How many pokes there have been; changes with each.
    pokes: Arc<tokio::sync::watch::Sender<u64>>,
}

/// The setup the latest poke named, none for the dictation shortcut's. A
/// press reads it as the session starts; the poke that stops a session
/// overwrites it only after that read.
#[derive(Debug, Clone, Default)]
pub struct Requested(Arc<Mutex<Option<String>>>);

impl Requested {
    pub fn get(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set(&self, setup: Option<String>) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = setup;
    }
}

impl Poke {
    /// The setup the latest poke named.
    pub fn requested(&self) -> Requested {
        self.requested.clone()
    }

    /// Changes with every poke, for what must look again when one comes.
    pub fn pokes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.pokes.subscribe()
    }

    /// A poke from a desktop shortcut's command (the control socket, or the
    /// `Toggle` method over D-Bus, which `myna toggle` and `gdbus call` use):
    /// the command runs on every press and again on every repeat of a held
    /// key, with no release to tell them apart. A poke close after another may
    /// be a repeat and is folded into it (see [`REPEAT_QUIET`]).
    pub fn poke(&self) {
        self.send(None, false);
    }

    /// A press that is one press: the portal's `Activated`, which has its
    /// `Deactivated` and no repeats. It is always a toggle at once, however
    /// soon after another poke, and a socket or D-Bus poke that follows it is
    /// a first press, never its repeat.
    pub fn press(&self) {
        self.send(None, true);
    }

    /// Never blocks: a full backlog drops the poke. Every poke is the user's
    /// activation, a repeat too, and the backend hears it at once: a held key
    /// may keep focus off the field while the controller is busy elsewhere.
    /// `setup` names the setup that should run if this poke starts a session.
    pub fn poke_setup(&self, setup: Option<String>) {
        self.send(setup, false);
    }

    fn send(&self, setup: Option<String>, single: bool) {
        self.requested.set(setup);
        self.pokes.send_modify(|count| *count += 1);
        let activation = self
            .activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        activation.signal();
        let at = Instant::now();
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Only a socket poke after a socket poke can be a repeat.
        let gap = match *last {
            Some((before, false)) if !single => Some(at.duration_since(before)),
            _ => None,
        };
        myna_core::dbg_log!("trigger", "poke, {gap:?} after the one before");
        *last = Some((at, single));
        let _sent = self.tx.try_send(Arrival { at, gap });
    }
}

impl ControlTrigger {
    pub fn new() -> Self {
        Self::with_quiet(REPEAT_QUIET)
    }

    fn with_quiet(quiet: Duration) -> Self {
        let (tx, rx) = mpsc::channel(BACKLOG);
        Self {
            poke: Poke {
                tx,
                last: Arc::new(Mutex::new(None)),
                activation: Arc::new(Mutex::new(Activation::none())),
                requested: Requested::default(),
                pokes: Arc::new(tokio::sync::watch::channel(0).0),
            },
            rx,
            pressed: false,
            candidate: None,
            later: None,
            streaming: false,
            quiet,
        }
    }

    pub fn poke(&self) -> Poke {
        self.poke.clone()
    }

    /// Tell `activation` of every poke as it arrives.
    pub fn hear(&self, activation: Activation) {
        *self
            .poke
            .activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = activation;
    }

    fn toggle(&mut self) -> TriggerEdge {
        self.pressed = !self.pressed;
        if self.pressed {
            TriggerEdge::Press
        } else {
            TriggerEdge::Release
        }
    }
}

impl Default for ControlTrigger {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Trigger for ControlTrigger {
    async fn next_edge(&mut self) -> Option<TriggerEdge> {
        loop {
            if let Some(candidate) = self.candidate {
                let next = if let Some(next) = self.later.take() {
                    Some(next)
                } else {
                    let deadline = candidate.at + candidate.follow();
                    myna_orchestrator::clock::timeout(
                        deadline.saturating_duration_since(Instant::now()),
                        self.rx.recv(),
                    )
                    .await
                    .ok()
                    .flatten()
                };
                self.candidate = None;
                match next {
                    Some(next) if next.gap.is_some_and(|gap| gap < candidate.follow()) => {
                        self.streaming = true;
                        continue;
                    }
                    next => self.later = next,
                }
                return Some(self.toggle());
            }
            let arrival = match self.later.take() {
                Some(arrival) => arrival,
                None => self.rx.recv().await?,
            };
            if arrival.gap.is_none_or(|gap| gap >= self.quiet) {
                self.streaming = false;
                return Some(self.toggle());
            }
            // Repeats come close together; a person's next press does not, even
            // right after letting go of a held key. A loaded machine delays
            // the last repeat (a stalled guest: 549 ms), which no person's
            // press that soon after the hold's own repeats can be told from.
            if self.streaming && arrival.gap.is_some_and(|gap| gap < REPEAT_STREAM_FOLLOW) {
                continue;
            }
            self.streaming = false;
            self.candidate = Some(arrival);
        }
    }

    /// Drop queued pokes *without* flipping `pressed` — called by the
    /// controller at the end of an utterance to swallow hotkey spam that
    /// arrived during Finalizing, so the next real tap still delivers `Press`.
    async fn discard_pending(&mut self) {
        let mut discarded = self.candidate.take().is_some() | self.later.take().is_some();
        while self.rx.try_recv().is_ok() {
            discarded = true;
        }
        // The rest of a held key's stream may still be on its way.
        self.streaming |= discarded;
    }

    /// Force `pressed` back to `false` when an utterance ended for a reason
    /// other than a matching `Release` (e.g. focus loss), so the next poke
    /// still delivers `Press` (see the `Trigger::resync` doc comment).
    async fn resync(&mut self) {
        self.pressed = false;
    }
}

/// Bind the control socket at `path` and turn every connection into a poke.
/// The bind is retried with
/// backoff: `$XDG_RUNTIME_DIR` is created by `pam_systemd`, so a daemon that
/// starts early can find it not there yet. The first failure is logged, the
/// repeats only under `MYNA_DEBUG`.
pub async fn listen(path: PathBuf, poke: Poke) {
    let (listener, _socket) = bind_retrying("trigger", "control socket", &path).await;
    while let Ok((mut conn, _)) = listener.accept().await {
        let mut buf = [0u8; 16];
        drop(conn.read(&mut buf).await); // content ignored; presence is the signal
        poke.poke();
    }
}

/// Client side of `--toggle`: connect to the daemon's control socket and poke
/// it. Returns an error if no daemon is listening.
pub async fn send_toggle(path: impl AsRef<Path>) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut conn = UnixStream::connect(path.as_ref()).await?;
    conn.write_all(b"toggle").await?;
    conn.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trigger on a fresh socket. These tests poke faster than a person,
    /// so bursts are not coalesced unless `quiet` says so.
    fn listening_with(tag: &str, quiet: Duration) -> (ControlTrigger, PathBuf) {
        let path = std::env::temp_dir().join(format!("myna-ctl-{tag}-{}.sock", std::process::id()));
        let trigger = ControlTrigger::with_quiet(quiet);
        drop(std::fs::remove_file(&path));
        tokio::spawn(listen(path.clone(), trigger.poke()));
        (trigger, path)
    }

    fn listening(tag: &str) -> (ControlTrigger, PathBuf) {
        listening_with(tag, Duration::ZERO)
    }

    async fn toggle(path: &Path) {
        for _ in 0..100 {
            if send_toggle(path).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the control socket never came up");
    }

    #[test]
    fn a_poke_names_the_setup_it_starts() {
        let trigger = ControlTrigger::new();
        let (poke, requested) = (trigger.poke(), trigger.poke().requested());
        assert_eq!(requested.get(), None);
        poke.poke_setup(Some("mine".into()));
        assert_eq!(requested.get().as_deref(), Some("mine"));
        poke.poke();
        assert_eq!(requested.get(), None);
    }

    #[tokio::test]
    async fn each_poke_alternates_press_release() {
        let (mut trigger, path) = listening("alternate");

        toggle(&path).await;
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        toggle(&path).await;
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
        toggle(&path).await;
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
    }

    // A socket poke and a D-Bus poke are the same toggle.
    #[tokio::test]
    async fn the_socket_and_a_poke_share_one_parity() {
        let (mut trigger, path) = listening("shared");

        trigger.poke().poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        toggle(&path).await;
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
    }

    #[tokio::test]
    async fn toggle_without_daemon_errors_cleanly() {
        let path = std::env::temp_dir().join("myna-ctl-absent.sock");
        drop(std::fs::remove_file(&path));
        assert!(send_toggle(&path).await.is_err());
    }

    // Hotkey-spam regression: pokes that arrive while the controller has the
    // trigger paused (Finalizing) queue up. `discard_pending()` drops them
    // WITHOUT flipping `pressed`, so the next real poke still lands as the
    // expected edge (no phantom Recording→Finalizing cycles, no "first tap
    // does nothing" desync).
    #[tokio::test]
    async fn discard_pending_drains_backlog_without_flipping_parity() {
        let (mut trigger, path) = listening("drain");

        // Start dictation, then "end" it — trigger is now at pressed=false.
        toggle(&path).await;
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        toggle(&path).await;
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));

        // The user spamming the hotkey during Finalizing.
        for _ in 0..5 {
            toggle(&path).await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;

        trigger.discard_pending().await;

        tokio::time::sleep(REPEAT_FOLLOW).await;
        toggle(&path).await;
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!has_edge(&mut trigger).await, "spam survived the drain");
    }

    #[tokio::test]
    async fn discard_pending_is_a_noop_when_empty() {
        let mut trigger = ControlTrigger::new();
        tokio::time::timeout(Duration::from_millis(200), trigger.discard_pending())
            .await
            .expect("discard_pending must not block on an empty backlog");
    }

    /// Whether an edge is waiting, without waiting for one.
    async fn has_edge(trigger: &mut ControlTrigger) -> bool {
        tokio::time::timeout(Duration::from_millis(1), trigger.next_edge())
            .await
            .is_ok()
    }

    // A held shortcut on X11: xfsettingsd runs its command again on every key
    // repeat, after the repeat delay (500 ms on Xubuntu) and then every 50 ms.
    #[tokio::test(start_paused = true)]
    async fn a_held_keys_repeats_are_one_toggle() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut last = Instant::now();
        for _ in 0..20 {
            poke.poke();
            last = Instant::now();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        assert!(!has_edge(&mut trigger).await, "a repeat toggled again");

        // Quiet as long as a repeat may lag: a press, taken at once.
        tokio::time::sleep_until(last + REPEAT_QUIET).await;
        poke.poke();
        let now = tokio::time::timeout(Duration::from_millis(1), trigger.next_edge()).await;
        assert_eq!(
            now,
            Ok(Some(TriggerEdge::Release)),
            "the press was not taken at once"
        );
    }

    // Every poke is the user's activation, a held key's repeats included: the
    // backend hears each as it arrives, whoever reads the edges and whenever,
    // through pokes handed out before it was set.
    #[tokio::test(start_paused = true)]
    async fn every_poke_signals_the_activation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let trigger = ControlTrigger::new();
        let poke = trigger.poke();
        let heard = Arc::new(AtomicUsize::new(0));
        trigger.hear(Activation::new({
            let heard = Arc::clone(&heard);
            move || {
                heard.fetch_add(1, Ordering::SeqCst);
            }
        }));
        poke.poke();
        tokio::time::sleep(Duration::from_millis(500)).await;
        for _ in 0..20 {
            poke.poke();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(heard.load(Ordering::SeqCst), 21);
    }

    // A press soon after a held key's release is a press: repeats come close
    // together, a person's next press does not.
    #[tokio::test(start_paused = true)]
    async fn a_press_soon_after_a_hold_toggles() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        tokio::time::sleep(Duration::from_millis(500)).await;
        for _ in 0..30 {
            poke.poke();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        assert!(!has_edge(&mut trigger).await, "a repeat toggled");
        tokio::time::sleep(Duration::from_millis(650)).await;
        poke.poke();
        let edge = tokio::time::timeout(REPEAT_QUIET, trigger.next_edge()).await;
        assert_eq!(
            edge,
            Ok(Some(TriggerEdge::Release)),
            "the press was dropped"
        );
    }

    // Shape 2 of the held-key race: the last repeat of a 2 s hold came 250 ms
    // after the one before it (a stalled guest), and read as a press it
    // stopped the dictation the hold had started.
    #[tokio::test(start_paused = true)]
    async fn a_last_repeat_a_stall_late_is_not_a_press() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();
        let (edges, mut seen) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(edge) = trigger.next_edge().await {
                let _sent = edges.send(edge);
            }
        });

        poke.poke();
        tokio::time::sleep(Duration::from_millis(500)).await;
        for _ in 0..20 {
            poke.poke();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        poke.poke();
        tokio::time::sleep(REPEAT_QUIET * 2).await;
        assert_eq!(seen.try_recv(), Ok(TriggerEdge::Press));
        assert_eq!(
            seen.try_recv(),
            Err(mpsc::error::TryRecvError::Empty),
            "the late last repeat toggled"
        );
    }

    // The stop of a held-key start is a press like any other: REPEAT_STREAM_FOLLOW
    // only folds pokes inside a stream, so a stop a person makes after the
    // hold is read at once (past REPEAT_QUIET) or after the same wait as
    // before (REPEAT_FOLLOW_LATE, between REPEAT_STREAM_FOLLOW and it).
    #[tokio::test(start_paused = true)]
    async fn the_stop_after_a_held_start_is_read_as_fast_as_before() {
        for (after, wait) in [
            (Duration::from_millis(900), Duration::ZERO),
            (Duration::from_millis(500), REPEAT_FOLLOW_LATE),
        ] {
            let mut trigger = ControlTrigger::new();
            let poke = trigger.poke();
            poke.poke();
            tokio::time::sleep(Duration::from_millis(500)).await;
            for _ in 0..30 {
                poke.poke();
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
            assert!(!has_edge(&mut trigger).await, "a repeat toggled");
            tokio::time::sleep(after.saturating_sub(Duration::from_millis(50))).await;
            poke.poke();
            let pressed = Instant::now();
            assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
            assert_eq!(pressed.elapsed(), wait, "stop {after:?} after the hold");
        }
    }

    // A repeat stream's next repeat comes within REPEAT_STREAM_FOLLOW: a poke
    // that long after the last is a person's press.
    #[tokio::test(start_paused = true)]
    async fn a_press_a_stream_follow_after_the_last_repeat_toggles() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut last = Instant::now();
        for _ in 0..5 {
            poke.poke();
            last = Instant::now();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        assert!(!has_edge(&mut trigger).await, "a repeat toggled");
        tokio::time::sleep_until(last + REPEAT_STREAM_FOLLOW).await;
        poke.poke();
        let edge = tokio::time::timeout(REPEAT_QUIET, trigger.next_edge()).await;
        assert_eq!(
            edge,
            Ok(Some(TriggerEdge::Release)),
            "the press was dropped"
        );
    }

    // A second press soon after the first is one, once no repeat follows it.
    #[tokio::test(start_paused = true)]
    async fn a_quick_second_press_still_toggles() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(Duration::from_millis(300)).await;
        poke.poke();
        let pressed = Instant::now();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
        assert!(
            pressed.elapsed() >= REPEAT_FOLLOW,
            "decided before a repeat could follow"
        );
    }

    // That second press held down: it toggles, its repeats do not.
    #[tokio::test(start_paused = true)]
    async fn a_quick_second_press_held_toggles_once() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        tokio::time::sleep(Duration::from_millis(300)).await;
        poke.poke();
        tokio::time::sleep(Duration::from_millis(550)).await;
        for _ in 0..10 {
            poke.poke();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
        assert!(!has_edge(&mut trigger).await, "a repeat toggled");
    }

    // A loaded machine delays a held key's repeats: the first came 494 ms
    // after the press and the second 549 ms after that (a 25 % steal guest).
    #[tokio::test(start_paused = true)]
    async fn a_held_key_on_a_loaded_machine_starts_one_dictation() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        tokio::time::sleep(Duration::from_millis(494)).await;
        poke.poke();
        tokio::time::sleep(Duration::from_millis(549)).await;
        for gap in [36, 6, 27, 22, 3, 14] {
            poke.poke();
            tokio::time::sleep(Duration::from_millis(gap)).await;
        }
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        assert!(!has_edge(&mut trigger).await, "a late repeat toggled");
    }

    // A stop that soon after the start (past any repeat delay) is a person's,
    // and waits REPEAT_FOLLOW_LATE for a repeat that does not come.
    #[tokio::test(start_paused = true)]
    async fn a_second_press_after_a_repeat_delay_still_toggles() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(Duration::from_millis(500)).await;
        poke.poke();
        let pressed = Instant::now();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
        assert_eq!(pressed.elapsed(), REPEAT_FOLLOW_LATE);
    }

    // A person starts a dictation (portal or D-Bus), then presses the shortcut
    // 0.6 s later and holds it 1.5 s: its first repeat comes 500 ms after the
    // press, which a socket poke right after a socket poke would be folded into.
    #[tokio::test(start_paused = true)]
    async fn a_held_stop_soon_after_a_single_press_start_is_one_stop() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.press();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(Duration::from_millis(600)).await;
        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
        tokio::time::sleep(Duration::from_millis(500)).await;
        for _ in 0..20 {
            poke.poke();
            tokio::time::sleep(Duration::from_millis(33)).await;
        }
        assert!(!has_edge(&mut trigger).await, "a repeat toggled");
    }

    // A single press is never a repeat, however soon it follows another.
    #[tokio::test(start_paused = true)]
    async fn single_presses_in_a_row_each_toggle() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.press();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(Duration::from_millis(100)).await;
        poke.press();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
        poke.press();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
    }

    // The controller reads the trigger in a select, so a read dropped while
    // it waits to see whether a repeat follows must not lose the press.
    #[tokio::test(start_paused = true)]
    async fn a_read_dropped_mid_decision_keeps_the_press() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(Duration::from_millis(300)).await;
        poke.poke();
        let early = tokio::time::timeout(Duration::from_millis(10), trigger.next_edge()).await;
        assert!(early.is_err(), "decided before a repeat could follow");
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
    }

    // A press read while deciding the one before it is not lost either.
    #[tokio::test(start_paused = true)]
    async fn a_press_after_the_window_is_kept() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        tokio::time::sleep(Duration::from_millis(300)).await;
        poke.poke();
        tokio::time::sleep(REPEAT_FOLLOW).await;
        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
    }

    #[tokio::test(start_paused = true)]
    async fn discard_pending_drops_a_press_being_decided() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(Duration::from_millis(300)).await;
        poke.poke();
        drop(tokio::time::timeout(Duration::from_millis(10), trigger.next_edge()).await);
        trigger.discard_pending().await;
        tokio::time::sleep(REPEAT_FOLLOW).await;
        assert!(!has_edge(&mut trigger).await, "the discarded press toggled");
        tokio::time::sleep(REPEAT_QUIET).await;
        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
    }

    // The utterance ends just before the held key's last repeat.
    #[tokio::test(start_paused = true)]
    async fn a_repeat_just_after_the_drain_does_not_press() {
        let mut trigger = ControlTrigger::new();
        let poke = trigger.poke();

        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(REPEAT_QUIET).await;
        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Release));
        tokio::time::sleep(Duration::from_millis(500)).await;
        for _ in 0..3 {
            poke.poke();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        trigger.discard_pending().await;
        poke.poke();
        tokio::time::sleep(REPEAT_FOLLOW).await;
        assert!(!has_edge(&mut trigger).await, "the last repeat pressed");
        tokio::time::sleep(REPEAT_QUIET).await;
        poke.poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
    }

    // Both channels make one stream: socket pokes repeating a D-Bus one.
    #[tokio::test]
    async fn the_socket_and_a_poke_share_one_stream() {
        let (mut trigger, path) = listening_with("stream", REPEAT_QUIET);

        trigger.poke().poke();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        tokio::time::sleep(Duration::from_millis(300)).await;
        toggle(&path).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        toggle(&path).await;
        tokio::time::sleep(REPEAT_FOLLOW + Duration::from_millis(50)).await;
        assert!(
            !has_edge(&mut trigger).await,
            "the socket's repeats toggled"
        );
    }

    // `$XDG_RUNTIME_DIR` missing at login: the bind waits for it.
    #[tokio::test(start_paused = true)]
    async fn the_bind_is_retried_until_the_directory_exists() {
        let dir = std::env::temp_dir().join(format!("myna-ctl-late-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let path = dir.join("myna-desktop.sock");
        let mut trigger = ControlTrigger::new();
        tokio::spawn(listen(path.clone(), trigger.poke()));

        tokio::time::sleep(Duration::from_secs(2)).await;
        std::fs::create_dir_all(&dir).unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(path.exists(), "bound once the directory appeared");

        send_toggle(&path).await.unwrap();
        assert_eq!(trigger.next_edge().await, Some(TriggerEdge::Press));
        drop(std::fs::remove_dir_all(&dir));
    }
}
