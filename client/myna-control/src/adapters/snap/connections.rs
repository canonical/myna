//! The snaps snapd lists as content slots, read into the neutral snapshot
//! of which backends exist and which feed Myna.

use std::collections::{BTreeMap, BTreeSet};

use myna_core::language::ModelFamily;
use serde::Deserialize;

use crate::domain::{ActiveBackendState, BackendIdentity, ConnectionSnapshot, ProviderStanding};

/// Content id of the slots Myna's `backend` plug can connect to.
pub const PROVIDER_CONTENT_ID: &str = "inference-provider";

/// The `task` slot attribute of a provider that transcribes speech. Other
/// inference snaps, LLMs such as gemma4, share [`PROVIDER_CONTENT_ID`].
pub const SPEECH_TO_TEXT_TASK: &str = "speech-to-text";

/// One content slot as `GET /v2/connections?select=all&interface=content`
/// lists it: its own attributes and the plugs connected to it.
#[derive(Clone, Debug, Deserialize)]
pub struct ContentSlot {
    pub(crate) snap: String,
    pub(crate) slot: String,
    #[serde(default)]
    attrs: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    connections: Vec<PlugReference>,
}

#[derive(Clone, Debug, Deserialize)]
struct PlugReference {
    snap: String,
    plug: String,
}

/// The `result` of that request. Its `established` and `plugs` lists say
/// nothing the slots do not.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ContentConnections {
    #[serde(default)]
    pub(crate) slots: Vec<ContentSlot>,
}

impl ContentConnections {
    /// The providers feeding `myna:backend`, and which are speech models.
    pub fn standing(&self) -> ProviderStanding {
        let feeding = self
            .slots
            .iter()
            .filter(|s| s.feeds_myna())
            .map(|s| s.snap.clone())
            .collect();
        let mut speech_models: Vec<String> = self
            .slots
            .iter()
            .filter(|s| s.is_model() && s.feeds_myna())
            .map(|s| s.snap.clone())
            .collect();
        speech_models.dedup();
        ProviderStanding::new(feeding, speech_models)
    }
}

impl ContentSlot {
    /// A [`PROVIDER_CONTENT_ID`] slot of a known Myna family's snap, or one
    /// whose `task` is [`SPEECH_TO_TEXT_TASK`]. The store rejects the
    /// attribute, so only the unpublished fake backend carries it.
    pub(crate) fn is_model(&self) -> bool {
        let attribute = |key: &str| self.attrs.get(key).and_then(serde_json::Value::as_str);
        attribute("content") == Some(PROVIDER_CONTENT_ID)
            && (attribute("task") == Some(SPEECH_TO_TEXT_TASK)
                || ModelFamily::from_id(&self.snap).is_some())
    }

    /// A text model or voice provider's slot, connected beside the speech
    /// model.
    pub(crate) fn is_helper_provider(&self) -> bool {
        crate::addons::is_addon(&self.snap)
    }

    pub(crate) fn feeds_myna(&self) -> bool {
        self.connections
            .iter()
            .any(|plug| plug.snap == "myna" && plug.plug == "backend")
    }
}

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
