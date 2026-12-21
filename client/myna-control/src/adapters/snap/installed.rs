//! The snaps snapd lists as installed, as the runtime-neutral
//! [`ComponentBuild`].

use crate::runtime::{ComponentBuild, RuntimeKind};

/// One installed snap as `GET /v2/snaps` lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct InstalledSnap {
    pub name: String,
    pub version: String,
    /// `x1` and up for one installed from a file.
    #[serde(default)]
    pub revision: String,
    /// The channel it follows; empty for one installed from a file.
    #[serde(default, rename = "tracking-channel")]
    pub channel: String,
}

impl From<&InstalledSnap> for ComponentBuild {
    fn from(snap: &InstalledSnap) -> Self {
        Self {
            name: snap.name.clone(),
            packaging: RuntimeKind::Snap,
            version: snap.version.clone(),
            detail: (!snap.revision.is_empty()).then(|| format!("rev {}", snap.revision)),
            channel: (!snap.channel.is_empty()).then(|| snap.channel.clone()),
        }
    }
}
