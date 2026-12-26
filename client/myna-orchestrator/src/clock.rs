//! Waits that a leap of the runtime's timer clock cannot cut short.
//!
//! tokio keeps the largest clock reading it ever took, so one reading ahead
//! of the rest, as a paused and resumed VM gave in the suspend-resume e2e,
//! makes every timer fire early until real time catches up: a 5 s timeout
//! after 60 us. These helpers check the time that really went by and, when
//! the timer was early, wait out the rest on a thread of the OS instead.

use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

/// An early fire shorter than this is rounding, not a leap.
const SLACK: Duration = Duration::from_millis(20);

/// Sleep for `duration`, however the timer clock moves.
pub async fn sleep(duration: Duration) {
    sleep_after(duration, tokio::time::sleep(duration)).await;
}

async fn sleep_after(duration: Duration, timer: impl Future<Output = ()>) {
    let end = Instant::now() + duration;
    timer.await;
    let left = end.saturating_duration_since(Instant::now());
    if left > SLACK {
        myna_core::info_log!(
            "clock",
            "a {duration:?} timer fired {left:?} early: waiting on a thread"
        );
        os_sleep(left).await;
    }
}

/// `tokio::time::timeout`, except that a timer firing early does not end the
/// wait: only `duration` of real time does.
///
/// # Errors
///
/// [`Elapsed`] when `future` did not finish within `duration`.
pub async fn timeout<F: Future>(duration: Duration, future: F) -> Result<F::Output, Elapsed> {
    timeout_after(duration, future, tokio::time::sleep(duration)).await
}

async fn timeout_after<F: Future>(
    duration: Duration,
    future: F,
    timer: impl Future<Output = ()>,
) -> Result<F::Output, Elapsed> {
    tokio::pin!(future);
    let end = Instant::now() + duration;
    tokio::select! {
        biased;
        out = &mut future => return Ok(out),
        () = timer => {}
    }
    let left = end.saturating_duration_since(Instant::now());
    if left <= SLACK {
        return Err(Elapsed);
    }
    myna_core::info_log!(
        "clock",
        "a {duration:?} timeout fired {left:?} early: waiting on a thread"
    );
    tokio::select! {
        biased;
        out = &mut future => Ok(out),
        () = os_sleep(left) => Err(Elapsed),
    }
}

/// The wait ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

impl std::fmt::Display for Elapsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("deadline has elapsed")
    }
}

impl std::error::Error for Elapsed {}

/// Wait `duration` on a thread of the OS: unlike every tokio timer it does not
/// depend on the runtime's clock. For a cadence a user sees (the level meter),
/// which one reading of the clock ahead of the rest would freeze: a timer
/// registered at that reading falls due its distance later, 30 s in a VM that
/// thawed (suspend-resume e2e, run 51850391344).
pub async fn wait_on_thread(duration: Duration) {
    os_sleep(duration).await;
}

async fn os_sleep(duration: Duration) {
    if tokio::task::spawn_blocking(move || std::thread::sleep(duration))
        .await
        .is_err()
    {
        myna_core::info_log!("clock", "the waiting thread was lost");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant as Real;

    const WAIT: Duration = Duration::from_millis(300);

    /// A timer that fires at once, as after a leap of the clock.
    fn leapt() -> std::future::Ready<()> {
        std::future::ready(())
    }

    #[tokio::test]
    async fn a_sleep_whose_timer_fires_early_still_waits() {
        let began = Real::now();
        sleep_after(WAIT, leapt()).await;
        assert!(began.elapsed() >= WAIT, "{:?}", began.elapsed());
    }

    #[tokio::test]
    async fn a_timeout_whose_timer_fires_early_still_lets_the_future_finish() {
        let slow = async {
            tokio::time::sleep(Duration::from_millis(60)).await;
            7
        };
        assert_eq!(timeout_after(WAIT, slow, leapt()).await, Ok(7));
    }

    #[tokio::test]
    async fn a_timeout_whose_timer_fires_early_still_ends_after_the_time() {
        let began = Real::now();
        let out = timeout_after(WAIT, std::future::pending::<()>(), leapt()).await;
        assert_eq!(out, Err(Elapsed));
        assert!(began.elapsed() >= WAIT, "{:?}", began.elapsed());
    }

    #[tokio::test]
    async fn the_real_helpers_keep_their_contract() {
        assert_eq!(timeout(WAIT, async { 1 }).await, Ok(1));
        let began = Real::now();
        assert_eq!(
            timeout(Duration::from_millis(100), std::future::pending::<()>()).await,
            Err(Elapsed)
        );
        sleep(Duration::from_millis(50)).await;
        assert!(began.elapsed() >= Duration::from_millis(150));
    }
}
