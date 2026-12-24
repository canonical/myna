//! Telling that the machine slept under a live dictation. Suspend stops the
//! monotonic clock and not the wall clock, so wall minus monotonic grows by the
//! time asleep; the daemon needs no system bus, which its confinement lacks.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Wall time elapsed minus monotonic time elapsed, since some start.
pub(super) type Skew = Arc<dyn Fn() -> Duration + Send + Sync>;

/// A suspend shorter than this goes unnoticed, as does a clock set forward.
const MIN_SLEEP: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_secs(1);

pub(super) fn system_skew() -> Skew {
    let (monotonic, wall) = (Instant::now(), SystemTime::now());
    Arc::new(move || {
        // A wall clock set back reads as no sleep.
        let wall = wall.elapsed().unwrap_or(Duration::ZERO);
        wall.saturating_sub(monotonic.elapsed())
    })
}

pub(super) struct SleepWatch {
    skew: Skew,
    seen: Duration,
    told: bool,
}

impl SleepWatch {
    pub(super) fn new(skew: Skew) -> Self {
        let seen = skew();
        Self {
            skew,
            seen,
            told: false,
        }
    }

    /// Resolves once the machine has slept since the last look.
    pub(super) async fn slept(&mut self) {
        loop {
            let began = Instant::now();
            myna_orchestrator::clock::sleep(POLL).await;
            let real = began.elapsed();
            if real < POLL / 2 && !self.told {
                self.told = true;
                myna_core::info_log!(
                    "ctrl",
                    "a {POLL:?} timer fired after {real:?}: the runtime's clock is ahead"
                );
            }
            let now = (self.skew)();
            let gap = now.saturating_sub(self.seen);
            self.seen = now;
            if gap >= MIN_SLEEP {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn clock(seconds: &Arc<AtomicU64>) -> Skew {
        let seconds = Arc::clone(seconds);
        Arc::new(move || Duration::from_secs(seconds.load(Ordering::SeqCst)))
    }

    #[tokio::test(start_paused = true)]
    async fn a_sleep_of_seconds_is_noticed_once() {
        let seconds = Arc::new(AtomicU64::new(0));
        let mut watch = SleepWatch::new(clock(&seconds));
        let jump = Arc::clone(&seconds);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            jump.store(40, Ordering::SeqCst);
        });
        tokio::time::timeout(Duration::from_secs(10), watch.slept())
            .await
            .expect("a 40 s sleep must be noticed");
        // Nothing more happened since: not noticed again.
        assert!(
            tokio::time::timeout(Duration::from_secs(10), watch.slept())
                .await
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_short_clock_drift_is_not_a_sleep() {
        let seconds = Arc::new(AtomicU64::new(0));
        let mut watch = SleepWatch::new(clock(&seconds));
        seconds.store(2, Ordering::SeqCst);
        assert!(
            tokio::time::timeout(Duration::from_secs(10), watch.slept())
                .await
                .is_err()
        );
    }
}
