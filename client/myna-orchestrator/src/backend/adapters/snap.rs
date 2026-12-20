//! The `provider.env` a snap of an earlier release wrote: its identity is
//! `SNAP_NAME`, not `PROVIDER_ID`.

use std::collections::HashMap;

/// The id a pre-`PROVIDER_ID` snap declared itself by.
pub(crate) fn legacy_id(env: &HashMap<String, String>) -> Option<&String> {
    env.get("SNAP_NAME").filter(|id| !id.is_empty())
}
