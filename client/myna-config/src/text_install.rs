//! Installing what a processing step or a reading aloud needs, GTK-free: a
//! text model or voice component of a curated provider snap, or the snap
//! itself. A snap that is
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
use crate::snap_changes::{apply_progress, ApplyProgress, ChangeInProgress};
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

/// Each curated provider snap's standing: text model, voice and speaker
/// identification snaps alike.
pub fn standings(
    installed: &[InstalledSnap],
    connections: &ContentConnections,
    network: &BTreeSet<String>,
) -> BTreeMap<String, Standing> {
    myna_core::text::CURATED
        .iter()
        .chain(&myna_core::voice_wire::CURATED)
        .chain(&myna_core::diarization::CURATED)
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

/// How much of the download snapd is running for `snap` has arrived, in
/// percent. Each download is counted by itself: snapd names the size of
/// the next only once it starts, so a sum would have to guess. None while
/// nothing downloads.
pub fn download_percent(changes: &[ChangeInProgress], snap: &str) -> Option<u8> {
    match apply_progress(changes, snap)? {
        // snapd's placeholder for a size it does not know yet is 1.
        ApplyProgress::Download { done, total, .. } if total > 1 => {
            u8::try_from(u128::from(done) * 100 / u128::from(total)).ok()
        }
        ApplyProgress::Download { .. } | ApplyProgress::Change { .. } => None,
    }
}

/// The root set-up that installs `components` of `snap`, or with none the
/// snap alone, and connects it when it is not.
pub(crate) fn set_up_plan(snap: &str, components: &[String], standing: Standing) -> SetUpPlan {
    let mut installs: Vec<String> = components.iter().map(|c| format!("{snap}+{c}")).collect();
    if installs.is_empty() && !standing.installed {
        installs.push(snap.to_owned());
    }
    SetUpPlan {
        flag: false,
        installs,
        connect: (!standing.connected).then(|| snap.to_owned()),
    }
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
        let plan = set_up_plan(snap, components, standing);
        configurator.set_up(&plan, cancellation.clone()).await?;
    }
    if dictating.await {
        return Ok(());
    }
    configurator.restart_myna(cancellation).await
}

/// Start the stopped service of the add-on `snap` again.
pub async fn restart(
    configurator: &dyn SystemConfigurator,
    snap: &str,
    cancellation: crate::command::CancellationToken,
) -> Result<(), SystemConfiguratorError> {
    configurator.restart_service(snap, cancellation).await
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
    remove_only(configurator, snap, component, follow).await?;
    if dictating.await {
        return Ok(());
    }
    configurator.restart_myna(follow.cancellation.clone()).await
}

/// Remove `snap`, or only its `component`, and leave the daemon be: for a
/// snap it does not run on.
pub async fn remove_only(
    configurator: &dyn SystemConfigurator,
    snap: &str,
    component: Option<&str>,
    follow: &Follow<'_>,
) -> Result<(), SystemConfiguratorError> {
    let started = configurator
        .remove_addon(snap, component, follow.cancellation.clone())
        .await?;
    match started {
        Some(change) => finish(configurator, snap, &change, follow).await,
        None => Ok(()),
    }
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
    fn progress_is_the_running_download_of_a_change_on_the_snap() {
        let changes = |status: &str, done: u64, total: u64| {
            let task = serde_json::json!({"kind": "download-component", "status": status,
                "progress": {"label": "myna-text+model-x", "done": done, "total": total}});
            crate::snap_changes::parse_changes(serde_json::json!([{"id": "1",
                "summary": "Install \"myna-text\" snap with component", "tasks": [task]}]))
            .unwrap()
        };
        let of = |status, done, total| download_percent(&changes(status, done, total), "myna-text");
        assert_eq!(of("Doing", 43, 100), Some(43));
        assert_eq!(of("Doing", 0, 1), None);
        assert_eq!(of("Done", 100, 100), None);
        assert_eq!(
            download_percent(&changes("Doing", 1, 2), "myna-translation"),
            None
        );
    }

    #[test]
    fn the_set_up_installs_what_is_missing_and_connects_what_is_not() {
        let standing = |installed, connected| Standing {
            installed,
            connected,
            network: false,
        };
        let plan = |components: &[&str], standing| {
            let components: Vec<String> = components.iter().map(|c| (*c).to_owned()).collect();
            set_up_plan("myna-text", &components, standing)
        };
        assert_eq!(plan(&[], standing(false, false)).installs, ["myna-text"]);
        assert!(plan(&[], standing(true, false)).installs.is_empty());
        assert_eq!(
            plan(&["m1"], standing(false, false)).installs,
            ["myna-text+m1"]
        );
        assert_eq!(
            plan(&["m1"], standing(true, true)).installs,
            ["myna-text+m1"]
        );
        assert_eq!(
            plan(&[], standing(true, false)).connect.as_deref(),
            Some("myna-text")
        );
        assert_eq!(plan(&[], standing(true, true)).connect, None);
    }

    #[test]
    fn the_voice_snap_stands_beside_the_text_providers() {
        let connections: ContentConnections = serde_json::from_value(serde_json::json!({
            "slots": [{"snap": "myna-piper", "slot": "provider",
                "connections": [{"snap": "myna", "plug": "backend"}]}]
        }))
        .unwrap();
        let installed = [InstalledSnap {
            name: "myna-piper".into(),
            version: "1".into(),
            ..InstalledSnap::default()
        }];
        let standings = standings(&installed, &connections, &BTreeSet::new());
        let piper = standings["myna-piper"];
        assert!(piper.installed && piper.connected && !piper.network);
        assert!(!standings["myna-text"].installed);
        assert!(!standings["myna-diarization"].installed);
    }

    #[test]
    fn a_dictation_under_way_is_any_state_but_idle_and_its_notices() {
        assert!(dictating("recording") && dictating("finalizing"));
        assert!(!dictating("idle") && !dictating("error") && !dictating(""));
    }
}
