//! How much of what the captions said can be scrolled back to.

use crate::settings::Store;

/// Characters kept for each setup, beside the words its caption shows.
pub const KEY: &str = "captions-scrollback";

/// About an hour of speech.
pub const DEFAULT: usize = 50_000;
/// About ten hours.
pub const MOST: usize = 500_000;

pub(crate) fn from_store(store: &Store) -> usize {
    store.stored_int(KEY).map_or(DEFAULT, |chars| {
        usize::try_from(chars).unwrap_or(0).min(MOST)
    })
}
