//! The snaps snapd lists as content slots, read into the neutral snapshot
//! of which backends exist and which feed Myna.

use std::collections::BTreeSet;

use crate::domain::{ActiveBackendState, BackendIdentity, ConnectionSnapshot, ContentConnections};

/// The models on the machine and the ones `myna:backend` is connected to.
///
/// A slot's content id is its own attribute, never the plug's: snapd keeps a
/// connection across a refresh that changed the plug's content id.
pub fn connection_snapshot(connections: &ContentConnections) -> ConnectionSnapshot {
    let mut discovered = BTreeSet::new();
    let mut connected = BTreeSet::new();
    let mut strays = BTreeSet::new();
    for slot in connections.slots.iter().filter(|s| !s.is_helper_provider()) {
        let backend = BackendIdentity::new(&slot.snap, &slot.slot);
        match (slot.is_model(), slot.feeds_myna()) {
            (true, true) => {
                connected.insert(backend.clone());
                discovered.insert(backend);
            }
            (true, false) => {
                discovered.insert(backend);
            }
            (false, true) => {
                strays.insert(backend);
            }
            (false, false) => {}
        }
    }

    let connected: Vec<_> = connected.into_iter().collect();
    let active_state = match connected.as_slice() {
        [] => ActiveBackendState::Disconnected,
        [backend] => ActiveBackendState::Connected(backend.clone()),
        backends => ActiveBackendState::MultiplyConnected(backends.to_vec()),
    };
    ConnectionSnapshot {
        backends: discovered.into_iter().collect(),
        active_state,
        connected,
        strays: strays.into_iter().collect(),
    }
}
