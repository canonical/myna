//! Installing what a processing step or a reading aloud needs, GTK-free: a
//! text model or voice component of a curated provider provider, or the provider
//! itself. A provider that is
//! installed and connected takes one request as the user; anything else one
//! root set-up that installs and connects it. Either way costs one prompt,
//! and the daemon then restarts, unless it is dictating: only a daemon
//! started after a connection mounts it, and the runtime setting a provider's
//! security profiles up again, as a component install does, can unmount
//! every share from a running one
//! (<https://bugs.launchpad.net/snapd/+bug/2175592>). The daemon notices
//! that by itself (`myna_orchestrator::backend::lost`), but only some
//! seconds later, and a press meanwhile is lost; restarting here closes
//! that gap. With the bug fixed, only a new connection needs the restart.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use crate::activity::Activity;
use crate::adapters::snap::install::components_request;
use crate::domain::ProviderStanding;
use crate::install_progress::{STALL, Tracker};
use crate::ports::SystemConfiguratorError;
use crate::provider_install::{ChangeFailure, Follow, follow_change};
use crate::runtime::{ComponentBuild, PackageRuntime, SetUpPlan};

/// Where a curated provider provider stands on this machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    pub installed: bool,
    /// `myna:backend` is connected to its slot.
    pub connected: bool,
    /// Its `network` plug is connected: it can reach the internet.
    pub network: bool,
}

/// Each curated provider provider's standing: text model, voice and speaker
/// identification providers alike.
pub fn standings(
    installed: &[ComponentBuild],
    standing: &ProviderStanding,
    network: &BTreeSet<String>,
) -> BTreeMap<String, Standing> {
    myna_graphs::text::CURATED
        .iter()
        .chain(&myna_core::voice_wire::CURATED)
        .chain(&myna_core::diarization::CURATED)
        .map(|&provider| {
            let standing = Standing {
                installed: installed.iter().any(|s| s.name == provider),
                connected: standing.feeds_myna(provider),
                network: network.contains(provider),
            };
            (provider.to_owned(), standing)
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

/// What the page shows of the install of one provider: how much of its
/// downloads has arrived, held across the gap between one download and the
/// next as onboarding's [`Tracker`] holds it. None until a download shows.
#[derive(Debug)]
pub struct Meter {
    tracker: Tracker,
    percent: Option<u8>,
}

impl Default for Meter {
    fn default() -> Self {
        Self::new()
    }
}

impl Meter {
    pub fn new() -> Self {
        Self {
            tracker: Tracker::new(0, STALL),
            percent: None,
        }
    }

    /// Fold in one read of the runtime's changes at `now`: the unfinished change
    /// on `provider` that downloads, if one is listed. `read` is None when
    /// the runtime could not be read, which leaves the position where it was.
    pub fn read(&mut self, read: Option<&[Activity]>, provider: &str, now: Instant) -> Option<u8> {
        let Some(changes) = read else {
            self.tracker.unreadable(now);
            return self.percent;
        };
        let download = changes
            .iter()
            .find(|change| change.concerns(&[provider]) && change.downloads().any);
        if let Some(change) = download {
            let progress = self.tracker.observe(change, now);
            // Never a whole download while the change is listed: the next
            // one's size is announced only when its task starts.
            self.percent = Some(progress.percent.min(99));
        }
        self.percent
    }
}

/// The root set-up that installs `components` of `provider`, or with none the
/// provider alone, and connects it when it is not.
pub fn set_up_plan(provider: &str, components: &[String], standing: Standing) -> SetUpPlan {
    let mut installs: Vec<String> = components
        .iter()
        .map(|c| format!("{provider}+{c}"))
        .collect();
    if installs.is_empty() && !standing.installed {
        installs.push(provider.to_owned());
    }
    SetUpPlan {
        prerequisites: false,
        installs,
        connect: (!standing.connected).then(|| provider.to_owned()),
    }
}

/// Install `components` of `provider`, or with none the provider alone, and restart
/// the daemon unless `dictating` says it is busy.
pub async fn install(
    runtime: &dyn PackageRuntime,
    provider: &str,
    components: &[String],
    standing: Standing,
    follow: &Follow<'_>,
    dictating: impl Future<Output = bool>,
) -> Result<(), SystemConfiguratorError> {
    let cancellation = follow.cancellation.clone();
    if standing.installed && standing.connected && !components.is_empty() {
        let started = runtime
            .install_components(provider, components, cancellation.clone())
            .await?;
        if let Some(change) = started {
            finish(runtime, provider, &change, follow).await?;
        }
    } else {
        let plan = set_up_plan(provider, components, standing);
        runtime.set_up(&plan, cancellation.clone()).await?;
    }
    if dictating.await {
        return Ok(());
    }
    runtime.restart_daemon(cancellation).await
}

/// Start the stopped service of the add-on `provider` again.
pub async fn restart(
    runtime: &dyn PackageRuntime,
    provider: &str,
    cancellation: crate::command::CancellationToken,
) -> Result<(), SystemConfiguratorError> {
    runtime.restart_provider(provider, cancellation).await
}

/// Remove the add-on `provider`, or only its `component`, then restart the
/// daemon unless `dictating`, as after an install.
pub async fn remove(
    runtime: &dyn PackageRuntime,
    provider: &str,
    component: Option<&str>,
    follow: &Follow<'_>,
    dictating: impl Future<Output = bool>,
) -> Result<(), SystemConfiguratorError> {
    remove_only(runtime, provider, component, follow).await?;
    if dictating.await {
        return Ok(());
    }
    runtime.restart_daemon(follow.cancellation.clone()).await
}

/// Remove `provider`, or only its `component`, and leave the daemon be: for a
/// provider it does not run on.
pub async fn remove_only(
    runtime: &dyn PackageRuntime,
    provider: &str,
    component: Option<&str>,
    follow: &Follow<'_>,
) -> Result<(), SystemConfiguratorError> {
    let started = runtime
        .remove_provider(provider, component, follow.cancellation.clone())
        .await?;
    match started {
        Some(change) => finish(runtime, provider, &change, follow).await,
        None => Ok(()),
    }
}

/// Follow the runtime's `change` on `provider` to its end.
async fn finish(
    runtime: &dyn PackageRuntime,
    provider: &str,
    change: &str,
    follow: &Follow<'_>,
) -> Result<(), SystemConfiguratorError> {
    follow_change(runtime, change, 0, follow, &|_| {})
        .await
        .map_err(|failure| match failure {
            ChangeFailure::Cancelled => SystemConfiguratorError::Cancelled,
            ChangeFailure::Failed(message) | ChangeFailure::Unreadable(message) => {
                SystemConfiguratorError::request_execution(
                    components_request(provider),
                    None,
                    message,
                )
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::snap::connections::ContentConnections;

    /// Change 3184's install of a provider and its model (2026-12-12), read
    /// once a second: the provider downloads, the component sits at 1/1, then
    /// bytes arrive.
    fn frame(provider: (&str, u64, u64), model: Option<(&str, u64, u64)>) -> Vec<Activity> {
        let task = |kind: &str, status: &str, label: &str, done, total| {
            serde_json::json!({"kind": kind, "status": status,
                "progress": {"label": label, "done": done, "total": total}})
        };
        let mut tasks = vec![task(
            "download-snap",
            provider.0,
            "myna-text",
            provider.1,
            provider.2,
        )];
        if let Some((status, done, total)) = model {
            let label = if total > 1 { "myna-text+model-x" } else { "" };
            tasks.push(task("download-component", status, label, done, total));
        }
        crate::adapters::snap::changes::parse_changes(serde_json::json!([{"id": "1",
            "kind": "install-snap", "ready": false, "status": "Doing",
            "summary": "Install \"myna-text\" snap with component", "tasks": tasks}]))
        .unwrap()
    }

    #[test]
    fn the_percentage_holds_between_downloads_and_never_falls() {
        const SNAP: u64 = 46_000_000;
        const MODEL: u64 = 730_000_000;
        let mut meter = Meter::new();
        let start = Instant::now();
        let frames = [
            frame(("Doing", SNAP / 2, SNAP), None),
            frame(("Done", SNAP, SNAP), None),
            frame(("Done", SNAP, SNAP), Some(("Doing", 1, 1))),
            frame(("Done", SNAP, SNAP), Some(("Doing", MODEL / 10, MODEL))),
            frame(("Done", SNAP, SNAP), Some(("Doing", MODEL / 2, MODEL))),
            frame(("Done", SNAP, SNAP), Some(("Done", MODEL, MODEL))),
        ];
        let mut last = 0;
        for (index, changes) in frames.iter().enumerate() {
            let now = start + std::time::Duration::from_secs(u64::try_from(index).unwrap());
            let shown = meter.read(Some(changes), "myna-text", now);
            let percent = shown.unwrap_or_else(|| panic!("frame {index}: no percentage"));
            assert!(
                percent >= last,
                "frame {index}: fell from {last} to {percent}"
            );
            last = percent;
        }
        assert_eq!(last, 99, "the change is still listed, mounting");
    }

    #[test]
    fn the_percentage_stays_when_providerd_cannot_be_read_and_when_the_change_is_gone() {
        let mut meter = Meter::new();
        let start = Instant::now();
        let moving = frame(("Done", 9, 9), Some(("Doing", 5_000, 10_000)));
        let seen = meter.read(Some(&moving), "myna-text", start);
        assert!(seen.is_some());
        let later = start + std::time::Duration::from_secs(30);
        assert_eq!(meter.read(None, "myna-text", later), seen);
        assert_eq!(meter.read(Some(&[]), "myna-text", later), seen);
    }

    #[test]
    fn another_providers_change_is_not_this_ones() {
        let mut meter = Meter::new();
        let other = frame(("Doing", 5, 10), None);
        assert_eq!(
            meter.read(Some(&other), "myna-translation", Instant::now()),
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
        assert_eq!(
            plan(&[], standing(true, false)).installs,
            <[String; 0]>::default()
        );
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
    fn the_voice_provider_stands_beside_the_text_providers() {
        let connections: ContentConnections = serde_json::from_value(serde_json::json!({
            "slots": [{"snap": "myna-piper", "slot": "provider",
                "connections": [{"snap": "myna", "plug": "backend"}]}]
        }))
        .unwrap();
        let installed = [ComponentBuild {
            name: "myna-piper".into(),
            version: "1".into(),
            ..ComponentBuild::default()
        }];
        let standings = standings(&installed, &connections.standing(), &BTreeSet::new());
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
