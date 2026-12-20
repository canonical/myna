//! Where a snap-confined process finds the real home's `IBus` address files.

/// The real home's config directory, which the snap-private `$HOME` is not.
pub(in crate::inject::ibus) const REAL_HOME: (&str, &str) = ("SNAP_REAL_HOME", ".config/ibus/bus");
