//! The `provider.env` a snap of an earlier release wrote: its identity is
//! `SNAP_NAME`, not `PROVIDER_ID`.

use std::collections::HashMap;

/// Why a backend at `location` may be unreachable from this process: a
/// snapd content share only exists inside the snap's mount namespace.
pub(crate) fn unreachable_hint(
    location: &str,
    is_set: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    (!is_set("SNAP") && location.starts_with("/var/snap/")).then_some(
        "a content share is only visible inside the snap - \
         `myna.status` reports what the daemon sees",
    )
}

/// The id a pre-`PROVIDER_ID` snap declared itself by.
pub(crate) fn legacy_id(env: &HashMap<String, String>) -> Option<&String> {
    env.get("SNAP_NAME").filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_outside_the_snap_hints_at_the_daemons_view() {
        assert!(unreachable_hint("/var/snap/myna-whisper/x/myna.sock", |_| false).is_some());
        assert!(unreachable_hint("/var/snap/myna-whisper/x/myna.sock", |_| true).is_none());
        assert!(unreachable_hint("/run/user/1000/myna/a.sock", |_| false).is_none());
    }
}
