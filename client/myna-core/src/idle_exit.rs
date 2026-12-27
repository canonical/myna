//! A child that quits when it has nothing to show, for the launcher that
//! starts it again when it has: a snap app left running keeps snapd from
//! refreshing its snap (#38), and the pill and the captions window are
//! hidden almost all of a session.
//!
//! The launcher asks with an environment variable naming whole seconds; one
//! that does not know it leaves the child resident, which is what an older
//! launcher gets from a newer child.

use std::time::{Duration, Instant};

/// `MYNA_HUD_IDLE_EXIT_S`: how long the pill stays hidden before the HUD quits.
pub const HUD_ENV: &str = "MYNA_HUD_IDLE_EXIT_S";
/// `MYNA_CAPTIONS_IDLE_EXIT_S`: how long no box is up before the captions
/// window's process quits.
pub const CAPTIONS_ENV: &str = "MYNA_CAPTIONS_IDLE_EXIT_S";

/// Whole seconds, at least one; anything else is no request.
#[must_use]
pub fn parse(value: Option<&str>) -> Option<Duration> {
    let secs: u64 = value?.trim().parse().ok()?;
    (secs > 0).then(|| Duration::from_secs(secs))
}

/// What the launcher asked of this process through `var`.
#[must_use]
pub fn requested(var: &str) -> Option<Duration> {
    parse(std::env::var(var).ok().as_deref())
}

/// Track how long `busy` has been false: true once it has been so for
/// `after`. `since` is the caller's memory of when it began.
pub fn idle_for(since: &mut Option<Instant>, busy: bool, now: Instant, after: Duration) -> bool {
    if busy {
        *since = None;
        return false;
    }
    now.saturating_duration_since(*since.get_or_insert(now)) >= after
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_is_counted_from_when_the_work_stopped() {
        let (start, after) = (Instant::now(), Duration::from_secs(20));
        let mut since = None;
        assert!(!idle_for(&mut since, false, start, after));
        assert!(!idle_for(
            &mut since,
            false,
            start + Duration::from_secs(19),
            after
        ));
        assert!(idle_for(
            &mut since,
            false,
            start + Duration::from_secs(20),
            after
        ));
        assert!(!idle_for(
            &mut since,
            true,
            start + Duration::from_secs(30),
            after
        ));
        assert_eq!(since, None, "work starts the count again");
        assert!(!idle_for(
            &mut since,
            false,
            start + Duration::from_secs(31),
            after
        ));
    }

    #[test]
    fn whole_seconds_or_nothing() {
        assert_eq!(parse(Some("20")), Some(Duration::from_secs(20)));
        assert_eq!(parse(Some(" 5\n")), Some(Duration::from_secs(5)));
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("-3"),
            Some("soon"),
            Some("1.5"),
        ] {
            assert_eq!(parse(off), None, "{off:?} leaves the child resident");
        }
    }
}
