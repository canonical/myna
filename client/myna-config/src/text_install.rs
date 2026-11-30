//! Installing what a processing step needs, GTK-free: a text model
//! component of a curated provider snap, or the snap itself. A snap that is
//! installed and connected takes one request as the user; anything else one
//! root set-up that installs and connects it. Either way costs one prompt,
//! and the daemon then restarts, unless it is dictating: only a daemon
//! started after a connection mounts it, and snapd setting a provider's
//! security profiles up again, as a component install does, can unmount
//! every share from a running one
//! (<https://bugs.launchpad.net/snapd/+bug/2175592>). The daemon notices
//! that by itself (`myna_orchestrator::backend::lost`), but only some
//! seconds later, and a press meanwhile is lost; restarting here closes
//! that gap. With the bug fixed, only a new connection needs the restart.

use std::collections::{BTreeMap, BTreeSet};

use crate::diagnostics::InstalledSnap;
use crate::domain::ContentConnections;
use crate::ports::{SetUpPlan, SystemConfigurator, SystemConfiguratorError};
use crate::snap_install::{components_request, follow_change, ChangeFailure, Follow};

/// Where a curated provider snap stands on this machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    pub installed: bool,
    /// `myna:backend` is connected to its slot.
    pub connected: bool,
    /// Its `network` plug is connected: it can reach the internet.
    pub network: bool,
}

/// Each curated provider snap's standing.
pub fn standings(
    installed: &[InstalledSnap],
    connections: &ContentConnections,
    network: &BTreeSet<String>,
) -> BTreeMap<String, Standing> {
    myna_core::text::CURATED
        .iter()
        .map(|&snap| {
            let standing = Standing {
                installed: installed.iter().any(|s| s.name == snap),
                connected: connections.feeds_myna(snap),
                network: network.contains(snap),
            };
            (snap.to_owned(), standing)
        })
        .collect()
}

/// Whether the daemon's `State` is a dictation under way.
pub fn dictating(state: &str) -> bool {
    matches!(
        state,
        "loading" | "recording" | "transcribing" | "finalizing"
    )
}

/// Install `components` of `snap`, or with none the snap alone, and restart
/// the daemon unless `dictating` says it is busy.
pub async fn install(
    configurator: &dyn SystemConfigurator,
    snap: &str,
    components: &[String],
    standing: Standing,
    follow: &Follow<'_>,
    dictating: impl std::future::Future<Output = bool>,
) -> Result<(), SystemConfiguratorError> {
    let cancellation = follow.cancellation.clone();
    if standing.installed && standing.connected && !components.is_empty() {
        let started = configurator
            .install_components(snap, components, cancellation.clone())
            .await?;
        if let Some(change) = started {
            finish(configurator, snap, &change, follow).await?;
        }
    } else {
        let mut installs: Vec<String> = components.iter().map(|c| format!("{snap}+{c}")).collect();
        if installs.is_empty() && !standing.installed {
            installs.push(snap.to_owned());
        }
        let plan = SetUpPlan {
            flag: false,
            installs,
            connect: (!standing.connected).then(|| snap.to_owned()),
        };
        configurator.set_up(&plan, cancellation.clone()).await?;
    }
    if dictating.await {
        return Ok(());
    }
    configurator.restart_myna(cancellation).await
}

/// Remove the add-on `snap`, or only its `component`, then restart the
/// daemon unless `dictating`, as after an install.
pub async fn remove(
    configurator: &dyn SystemConfigurator,
    snap: &str,
    component: Option<&str>,
    follow: &Follow<'_>,
    dictating: impl std::future::Future<Output = bool>,
) -> Result<(), SystemConfiguratorError> {
    let cancellation = follow.cancellation.clone();
    let started = configurator
        .remove_addon(snap, component, cancellation.clone())
        .await?;
    if let Some(change) = started {
        finish(configurator, snap, &change, follow).await?;
    }
    if dictating.await {
        return Ok(());
    }
    configurator.restart_myna(cancellation).await
}

/// Follow snapd's `change` on `snap` to its end.
async fn finish(
    configurator: &dyn SystemConfigurator,
    snap: &str,
    change: &str,
    follow: &Follow<'_>,
) -> Result<(), SystemConfiguratorError> {
    follow_change(configurator, change, 0, follow, &|_| {})
        .await
        .map_err(|failure| match failure {
            ChangeFailure::Cancelled => SystemConfiguratorError::Cancelled,
            ChangeFailure::Failed(message) | ChangeFailure::Unreadable(message) => {
                SystemConfiguratorError::snapd_execution(components_request(snap), None, message)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dictation_under_way_is_any_state_but_idle_and_its_notices() {
        assert!(dictating("recording") && dictating("finalizing"));
        assert!(!dictating("idle") && !dictating("error") && !dictating(""));
    }
}
