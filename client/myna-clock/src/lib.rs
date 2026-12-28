//! Waits and intervals that a leap of the runtime's timer clock cannot cut short.
//!
//! tokio keeps the largest clock reading it ever took, so one reading ahead
//! of the rest, as a paused and resumed VM gave in the suspend-resume e2e,
//! makes every timer fire early until real time catches up: a 5 s timeout
//! after 60 us. These helpers check the time that really went by and, when
//! the timer was early, wait out the rest on a thread of the OS instead.
//!
//! A timer registered at a reading that is itself ahead falls due late
//! instead, up to the size of the leap. Every wait here therefore also runs
//! against one shared thread that sleeps on the OS clock, and the first of
//! the two to fire ends the wait.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use tokio::time::Instant;

/// An early fire shorter than this is rounding, not a leap.
const SLACK: Duration = Duration::from_millis(20);

/// Consecutive ticks on time, by the clock of the OS, after which an
/// [`Interval`] stops registering a backstop for every tick.
const RELAX_AFTER: u32 = 10;

/// How often a relaxed [`Interval`] checks that its timer is still ticking.
#[cfg(not(test))]
const RELAXED: Duration = Duration::from_secs(1);
#[cfg(test)]
const RELAXED: Duration = Duration::from_millis(250);

/// Sleep for `duration`, however the timer clock moves.
pub async fn sleep(duration: Duration) {
    sleep_after(duration, tokio::time::sleep(duration)).await;
}

async fn sleep_after(duration: Duration, timer: impl Future<Output = ()>) {
    let end = Instant::now() + duration;
    tokio::select! {
        () = timer => {}
        () = backstop(duration) => return,
    }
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
        () = backstop(duration) => return Err(Elapsed),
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

/// `tokio::time::sleep_until`, held to the same contract as [`sleep`].
pub async fn sleep_until(deadline: Instant) {
    sleep(deadline.saturating_duration_since(Instant::now())).await;
}

/// `tokio::time::timeout_at`, held to the same contract as [`timeout`].
///
/// # Errors
///
/// [`Elapsed`] when `future` did not finish by `deadline`.
pub async fn timeout_at<F: Future>(deadline: Instant, future: F) -> Result<F::Output, Elapsed> {
    timeout(deadline.saturating_duration_since(Instant::now()), future).await
}

/// A [`sleep`] that can be started over, or never started: for a timer a
/// `select!` loop polls by reference.
pub struct Timer(Option<Pin<Box<dyn Future<Output = ()> + Send>>>);

impl std::fmt::Debug for Timer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Timer")
            .field("armed", &self.0.is_some())
            .finish()
    }
}

impl Timer {
    /// A timer that never fires until [`Timer::reset`].
    #[must_use]
    pub fn never() -> Self {
        Self(None)
    }

    /// A timer that fires after `duration`.
    #[must_use]
    pub fn after(duration: Duration) -> Self {
        Self(Some(Box::pin(sleep(duration))))
    }

    /// Start over, to fire after `duration`.
    pub fn reset(&mut self, duration: Duration) {
        *self = Self::after(duration);
    }
}

impl Future for Timer {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let Some(timer) = self.0.as_mut() else {
            return Poll::Pending;
        };
        let poll = timer.as_mut().poll(cx);
        if poll.is_ready() {
            self.0 = None;
        }
        poll
    }
}

/// `tokio::time::interval` with skipped ticks: the first tick is at once and
/// each later one is a `period` after the last tick was taken.
pub struct Interval {
    period: Duration,
    tokio: tokio::time::Interval,
    first: bool,
    armed: Option<(Instant, Backstop)>,
    /// When the last tick was taken, on the clock of the OS.
    last: std::time::Instant,
    /// Consecutive ticks that came when due.
    healthy: u32,
    /// The relaxed check, kept armed across ticks.
    watch: Option<Backstop>,
}

impl std::fmt::Debug for Interval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Interval")
            .field("period", &self.period)
            .finish_non_exhaustive()
    }
}

/// An [`Interval`] that ticks every `period`.
///
/// # Panics
///
/// When `period` is zero.
#[must_use]
pub fn interval(period: Duration) -> Interval {
    let mut tokio = tokio::time::interval(period);
    tokio.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    Interval {
        period,
        tokio,
        first: true,
        armed: None,
        last: std::time::Instant::now(),
        healthy: 0,
        watch: None,
    }
}

impl Interval {
    /// Wait for the next tick. Dropping the future loses no tick.
    ///
    /// Each tick starts with a backstop on the clock thread, so that a leap of
    /// the runtime's clock cannot hold it up. That costs the clock thread two
    /// wakeups a tick, which a meter ticking at 20 Hz pays all through a
    /// dictation. After [`RELAX_AFTER`] ticks that came on time the interval
    /// trusts its timer instead, and one backstop every [`RELAXED`] checks that
    /// it is still ticking: a stalled timer is found within that, and the
    /// interval goes back to a backstop per tick until it ticks on time again.
    pub async fn tick(&mut self) {
        if std::mem::take(&mut self.first) {
            self.tokio.tick().await;
            self.last = std::time::Instant::now();
            return;
        }
        if self.healthy >= RELAX_AFTER {
            self.relaxed_tick().await;
        } else {
            self.strict_tick().await;
        }
    }

    async fn strict_tick(&mut self) {
        let Self {
            period,
            tokio,
            armed,
            ..
        } = self;
        let (since, backstop) = armed.get_or_insert_with(|| {
            tokio.reset();
            (Instant::now(), backstop(*period))
        });
        loop {
            tokio::select! {
                biased;
                _ = tokio.tick() => {
                    if (*since + *period).saturating_duration_since(Instant::now()) <= SLACK {
                        break;
                    }
                }
                () = &mut *backstop => break,
            }
        }
        *armed = None;
        let taken = self.last.elapsed();
        self.last = std::time::Instant::now();
        if self.on_time(taken) {
            self.healthy += 1;
            if self.healthy == RELAX_AFTER {
                self.tokio.reset();
            }
        } else {
            self.healthy = 0;
        }
    }

    async fn relaxed_tick(&mut self) {
        loop {
            let Self {
                period,
                tokio,
                last,
                watch,
                ..
            } = self;
            let watch = watch.get_or_insert_with(|| backstop(RELAXED));
            tokio::select! {
                biased;
                _ = tokio.tick() => {
                    let taken = last.elapsed();
                    if early(*period, taken) {
                        // The timer fired early: wait out the rest on a thread.
                        os_sleep(period.saturating_sub(taken)).await;
                        self.restart();
                    } else {
                        *last = std::time::Instant::now();
                    }
                    return;
                }
                () = &mut *watch => {
                    self.watch = None;
                    if self.last.elapsed() > self.period * 2 {
                        // Nothing ticked for a while: the timer is stalled.
                        self.restart();
                        return;
                    }
                }
            }
        }
    }

    /// A tick taken `taken` after the last one is on time when it is between
    /// half a period and two. The timer ticks on a grid, so a tick taken late
    /// makes the next one come early by as much; that is jitter, not a fault.
    fn on_time(&self, taken: Duration) -> bool {
        !early(self.period, taken) && taken <= self.period * 2
    }

    /// Back to a backstop per tick, counting from this tick.
    fn restart(&mut self) {
        self.healthy = 0;
        self.watch = None;
        self.tokio.reset();
        self.last = std::time::Instant::now();
    }
}

/// A tick taken less than half a period after the last one.
fn early(period: Duration, taken: Duration) -> bool {
    taken < period / 2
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

/// Fires once `duration` has gone by on the clock of the clock thread, which
/// no reading taken by a runtime thread can move.
fn backstop(duration: Duration) -> Backstop {
    Backstop {
        duration,
        entry: None,
    }
}

struct Backstop {
    duration: Duration,
    entry: Option<(u64, Arc<Slot>)>,
}

impl Future for Backstop {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = &mut *self;
        let (_, slot) = this.entry.get_or_insert_with(|| {
            let slot = Arc::new(Slot::default());
            (wheel().add(this.duration, &slot), slot)
        });
        *lock(&slot.waker) = Some(cx.waker().clone());
        if slot.fired.load(Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl Drop for Backstop {
    fn drop(&mut self) {
        if let Some((id, _)) = self.entry.take() {
            wheel().remove(id);
        }
    }
}

#[derive(Default)]
struct Slot {
    fired: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The pending [`Backstop`]s, served by one thread. Callers stamp the
/// deadline with the reading of the OS clock and the thread is woken only when
/// that deadline is earlier than the one it already sleeps for: a client that
/// registers and cancels a backstop for every message costs it nothing.
struct Wheel {
    state: Mutex<State>,
    changed: Condvar,
    next: AtomicU64,
}

#[derive(Default)]
struct State {
    due: BTreeMap<(std::time::Instant, u64), Arc<Slot>>,
    at: HashMap<u64, std::time::Instant>,
    parked: Parked,
}

/// How long the wheel's thread waits for a first deadline before it parks.
const IDLE: Duration = Duration::from_secs(1);

/// What the wheel's thread is doing.
#[derive(Default, Clone, Copy)]
enum Parked {
    /// Going through the entries: it looks at them again before it sleeps.
    #[default]
    Running,
    Until(std::time::Instant),
    Forever,
}

fn wheel() -> &'static Wheel {
    static WHEEL: OnceLock<&'static Wheel> = OnceLock::new();
    WHEEL.get_or_init(|| {
        let wheel: &'static Wheel = Box::leak(Box::new(Wheel {
            state: Mutex::default(),
            changed: Condvar::new(),
            next: AtomicU64::new(0),
        }));
        let spawned = std::thread::Builder::new()
            .name("myna-clock".into())
            .spawn(move || wheel_thread(wheel));
        if spawned.is_err() {
            myna_core::info_log!("clock", "the OS clock thread did not start");
        }
        wheel
    })
}

impl Wheel {
    fn add(&self, duration: Duration, slot: &Arc<Slot>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let at = std::time::Instant::now() + duration;
        let mut state = lock(&self.state);
        state.at.insert(id, at);
        state.due.insert((at, id), Arc::clone(slot));
        let wake = match state.parked {
            Parked::Running => false,
            Parked::Until(until) => at < until,
            Parked::Forever => true,
        };
        drop(state);
        if wake {
            self.changed.notify_one();
        }
        id
    }

    fn remove(&self, id: u64) {
        let mut state = lock(&self.state);
        if let Some(at) = state.at.remove(&id) {
            state.due.remove(&(at, id));
        }
    }
}

fn wheel_thread(wheel: &'static Wheel) {
    let mut state = lock(&wheel.state);
    let mut idle_over = false;
    loop {
        let now = std::time::Instant::now();
        while let Some(entry) = state.due.first_entry() {
            let (at, id) = *entry.key();
            if at > now {
                break;
            }
            let slot = entry.remove();
            state.at.remove(&id);
            slot.fired.store(true, Ordering::Release);
            if let Some(waker) = lock(&slot.waker).take() {
                waker.wake();
            }
        }
        // With nothing due it stays up for a moment: a client that sets and
        // meets a timeout per message would else wake it for each one. A
        // deadline further off than that is noticed when it wakes.
        let first = state.due.keys().next().map(|&(at, _)| at);
        let sleep_until = match (first, idle_over) {
            (Some(at), _) => Some(at),
            (None, false) => Some(now + IDLE),
            (None, true) => None,
        };
        state.parked = sleep_until.map_or(Parked::Forever, Parked::Until);
        idle_over = false;
        state = match sleep_until {
            Some(at) => {
                let (state, timed_out) = wheel
                    .changed
                    .wait_timeout(state, at.saturating_duration_since(now))
                    .map_or_else(
                        |poisoned| {
                            let (state, result) = poisoned.into_inner();
                            (state, result.timed_out())
                        },
                        |(state, result)| (state, result.timed_out()),
                    );
                idle_over = timed_out && first.is_none();
                state
            }
            None => wheel
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        };
        state.parked = Parked::Running;
    }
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

    /// A timer that never fires, as one registered at a leaped reading.
    fn stuck() -> std::future::Pending<()> {
        std::future::pending()
    }

    #[tokio::test]
    async fn a_sleep_whose_timer_is_stuck_still_ends_on_time() {
        let began = Real::now();
        sleep_after(WAIT, stuck()).await;
        assert!(began.elapsed() >= WAIT, "{:?}", began.elapsed());
        assert!(began.elapsed() < WAIT * 3, "{:?}", began.elapsed());
    }

    #[tokio::test]
    async fn a_timeout_whose_timer_is_stuck_still_ends_on_time() {
        let began = Real::now();
        let out = timeout_after(WAIT, std::future::pending::<()>(), stuck()).await;
        assert_eq!(out, Err(Elapsed));
        assert!(began.elapsed() >= WAIT, "{:?}", began.elapsed());
        assert!(began.elapsed() < WAIT * 3, "{:?}", began.elapsed());
    }

    #[test]
    fn a_dropped_backstop_leaves_nothing_on_the_wheel() {
        let mut held = Box::pin(backstop(Duration::from_secs(3600)));
        assert!(
            held.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        let id = held.entry.as_ref().map(|(id, _)| *id).unwrap();
        let known = |id| {
            let state = lock(&wheel().state);
            state.at.contains_key(&id)
        };
        let deadline = Real::now() + Duration::from_secs(5);
        while !known(id) && Real::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(known(id));
        drop(held);
        assert!(!known(id));
    }

    /// Real time passes while the runtime's own clock stands still, as it
    /// does for a runtime whose timer clock was pushed ahead.
    fn hold_the_runtime_clock(duration: Duration) -> tokio::task::JoinHandle<()> {
        tokio::task::spawn_blocking(move || std::thread::sleep(duration))
    }

    #[tokio::test(start_paused = true)]
    async fn an_interval_keeps_ticking_while_the_runtimes_timers_stand_still() {
        let held = hold_the_runtime_clock(WAIT * 3);
        let mut every = interval(Duration::from_millis(50));
        every.tick().await;
        let began = Real::now();
        for _ in 0..4 {
            every.tick().await;
        }
        assert!(
            began.elapsed() >= Duration::from_millis(200),
            "{:?}",
            began.elapsed()
        );
        assert!(began.elapsed() < WAIT * 2, "{:?}", began.elapsed());
        drop(held);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tick_dropped_midway_keeps_its_place() {
        let held = hold_the_runtime_clock(WAIT * 3);
        let mut every = interval(Duration::from_millis(100));
        every.tick().await;
        let began = Real::now();
        let mut cx = Context::from_waker(Waker::noop());
        assert!(Box::pin(every.tick()).as_mut().poll(&mut cx).is_pending());
        std::thread::sleep(Duration::from_millis(60));
        every.tick().await;
        let took = began.elapsed();
        assert!(took >= Duration::from_millis(100), "{took:?}");
        assert!(took < Duration::from_millis(180), "{took:?}");
        drop(held);
    }

    #[tokio::test]
    async fn an_interval_ticks_at_once_then_after_its_period() {
        let began = Real::now();
        let mut every = interval(Duration::from_millis(80));
        every.tick().await;
        assert!(
            began.elapsed() < Duration::from_millis(40),
            "{:?}",
            began.elapsed()
        );
        every.tick().await;
        assert!(
            began.elapsed() >= Duration::from_millis(80),
            "{:?}",
            began.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_timer_started_over_fires_after_its_new_time() {
        let held = hold_the_runtime_clock(WAIT * 3);
        let mut timer = Timer::never();
        let mut cx = Context::from_waker(Waker::noop());
        assert!(Pin::new(&mut timer).poll(&mut cx).is_pending());
        timer.reset(WAIT / 3);
        let began = Real::now();
        (&mut timer).await;
        assert!(began.elapsed() >= WAIT / 3, "{:?}", began.elapsed());
        assert!(Pin::new(&mut timer).poll(&mut cx).is_pending());
        drop(held);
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

    #[tokio::test]
    async fn a_relaxed_interval_keeps_one_check_instead_of_one_per_tick() {
        let mut every = interval(Duration::from_millis(20));
        every.tick().await;
        // A loaded machine delivers a tick early or late now and then, which
        // sends the interval back to a backstop per tick: count the relaxed
        // ticks in a row, and ask only what a relaxed tick leaves behind.
        let mut kept = 0;
        for _ in 0..500 {
            let relaxed = every.healthy >= RELAX_AFTER;
            every.tick().await;
            if !(relaxed && every.healthy >= RELAX_AFTER) {
                kept = 0;
                continue;
            }
            assert!(every.watch.is_some(), "a relaxed tick left no check behind");
            kept += 1;
            if kept == 10 {
                return;
            }
        }
        panic!("never ticked relaxed ten times in a row ({kept} at the end)");
    }

    #[tokio::test]
    async fn a_tick_delivered_late_makes_the_next_one_early_and_that_is_jitter() {
        let every = interval(Duration::from_millis(60));
        // The timer ticks on a grid: 25 ms late, the next one is 35 ms behind.
        assert!(!early(every.period, Duration::from_millis(35)));
        assert!(every.on_time(Duration::from_millis(35)));
        // A timer that fired with a clock that leapt ahead is early.
        assert!(early(every.period, Duration::from_millis(5)));
        assert!(!every.on_time(Duration::from_millis(5)));
        assert!(!every.on_time(Duration::from_millis(121)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_relaxed_interval_finds_a_timer_that_stopped_and_ticks_on() {
        let mut every = interval(Duration::from_millis(50));
        every.healthy = RELAX_AFTER;
        every.first = false;
        every.last = Real::now();
        every.tokio.reset();
        // The runtime's timers stand still while real time goes by.
        let held = hold_the_runtime_clock(WAIT * 4);
        let began = Real::now();
        every.tick().await;
        assert!(began.elapsed() < WAIT * 3, "{:?}", began.elapsed());
        assert_eq!(every.healthy, 0);
        // And from then on a backstop per tick keeps it at its period.
        let began = Real::now();
        every.tick().await;
        every.tick().await;
        assert!(
            began.elapsed() >= Duration::from_millis(100),
            "{:?}",
            began.elapsed()
        );
        assert!(began.elapsed() < WAIT * 2, "{:?}", began.elapsed());
        drop(held);
    }
}
