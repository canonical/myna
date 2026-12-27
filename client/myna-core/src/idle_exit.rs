//! A child that quits when it has nothing to show, for the launcher that
//! starts it again when it has: a snap app left running keeps snapd from
//! refreshing its snap (#38), and the pill and the captions window are
//! hidden almost all of a session.
//!
//! The launcher asks with an environment variable naming whole seconds; one
//! that does not know it leaves the child resident, which is what an older
//! launcher gets from a newer child.

use std::time::Duration;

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

#[cfg(test)]
mod tests {
    use super::*;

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
