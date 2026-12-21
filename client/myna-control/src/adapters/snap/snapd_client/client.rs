use std::path::PathBuf;

use async_trait::async_trait;

use myna_core::language::ModelFamily;

use crate::activity::Activity;
use crate::adapters::snap::changes::parse_history;
use crate::adapters::snap::connections::ContentConnections;
use crate::adapters::snap::installed::InstalledSnap;
use crate::adapters::snap::processes;
use crate::addons::{is_addon, is_addon_component};
use crate::command::CancellationToken;
use crate::domain::ProviderStanding;
use crate::machine::ProcessMemory;
use crate::ports::RuntimeObserver;
use crate::runtime::ComponentBuild;

use super::protocol::{
    ABORT_BODY, CHANGES_ALL, CONTENT_CONNECTIONS, SNAPS, Started, blocking_apply_interface_action,
    blocking_change, blocking_changes_in_progress, blocking_get, blocking_read, blocking_start,
    blocking_user_daemons_enabled, install_body, removal_body,
};
use super::{
    DEFAULT_SNAPD_SOCKET, InterfaceAction, SnapdClient, SnapdError, SnapdOutcome, SnapdReads,
    SnapdTimeouts, is_valid_change_id, is_valid_snap_name, worker_panicked,
};

/// Real snapd client. Runs blocking Unix-socket I/O off the GTK main loop via
/// [`gio::spawn_blocking`] so callers on the main context are never blocked.
#[derive(Clone, Debug)]
pub struct UnixSocketSnapdClient {
    socket_path: PathBuf,
    timeouts: SnapdTimeouts,
}

impl UnixSocketSnapdClient {
    pub fn new() -> Self {
        Self::with_socket(DEFAULT_SNAPD_SOCKET)
    }

    /// The content connections, read on this thread: for the blocking
    /// pool only.
    pub fn content_connections_blocking(&self) -> Result<ContentConnections, SnapdError> {
        blocking_read(
            &self.socket_path,
            self.timeouts,
            CONTENT_CONNECTIONS,
            "the content connections",
            &CancellationToken::new(),
        )
    }

    pub fn with_socket(path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: path.into(),
            timeouts: SnapdTimeouts::default(),
        }
    }

    #[must_use]
    pub fn with_timeouts(mut self, timeouts: SnapdTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

impl Default for UnixSocketSnapdClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait(?Send)]
impl SnapdClient for UnixSocketSnapdClient {
    async fn apply_interface_action(
        &self,
        action: InterfaceAction,
        cancellation: CancellationToken,
    ) -> Result<SnapdOutcome, SnapdError> {
        let socket_path = self.socket_path.clone();
        let timeouts = self.timeouts;
        // Move all blocking socket I/O off the GTK main loop.
        let handle = gio::spawn_blocking(move || {
            blocking_apply_interface_action(&socket_path, timeouts, action, cancellation)
        });
        handle.await.map_err(worker_panicked)?
    }

    async fn changes_in_progress(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<Activity>, SnapdError> {
        let socket_path = self.socket_path.clone();
        let timeouts = self.timeouts;
        let handle = gio::spawn_blocking(move || {
            blocking_changes_in_progress(&socket_path, timeouts, cancellation)
        });
        handle.await.map_err(worker_panicked)?
    }

    async fn all_changes(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<Activity>, SnapdError> {
        let socket_path = self.socket_path.clone();
        let timeouts = self.timeouts;
        let handle = gio::spawn_blocking(move || {
            let result = blocking_get(
                &socket_path,
                timeouts,
                CHANGES_ALL,
                "the changes history",
                &cancellation,
            )?;
            parse_history(result.json).map_err(|message| SnapdError::Protocol {
                message: format!("could not parse the changes history: {message}"),
                body: result.body,
            })
        });
        handle.await.map_err(worker_panicked)?
    }

    async fn abort_change(
        &self,
        change_id: &str,
        cancellation: CancellationToken,
    ) -> Result<(), SnapdError> {
        if !is_valid_change_id(change_id) {
            return Err(SnapdError::Protocol {
                message: format!("refusing to abort invalid change id: {change_id:?}"),
                body: String::new(),
            });
        }
        let (socket_path, timeouts) = (self.socket_path.clone(), self.timeouts);
        let path = format!("/v2/changes/{change_id}");
        let handle = gio::spawn_blocking(move || {
            blocking_start(
                &socket_path,
                timeouts,
                "POST",
                &path,
                ABORT_BODY,
                &cancellation,
            )
        });
        match handle.await.map_err(worker_panicked)?? {
            Started::Sync => Ok(()),
            Started::Change(_) => Err(SnapdError::Protocol {
                message: "snapd answered an abort with a change".to_owned(),
                body: String::new(),
            }),
        }
    }

    async fn user_daemons_enabled(
        &self,
        cancellation: CancellationToken,
    ) -> Result<bool, SnapdError> {
        let socket_path = self.socket_path.clone();
        let timeouts = self.timeouts;
        let handle = gio::spawn_blocking(move || {
            blocking_user_daemons_enabled(&socket_path, timeouts, cancellation)
        });
        handle.await.map_err(worker_panicked)?
    }

    async fn install_snap(
        &self,
        snap: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SnapdError> {
        let (name, component) = match snap.split_once('+') {
            Some((name, component)) if crate::onboarding::is_model_component(name, component) => {
                (name, Some(component))
            }
            Some(_) => {
                return Err(SnapdError::Transport {
                    message: format!("invalid model component: {snap}"),
                });
            }
            None => (snap, None),
        };
        if !is_valid_snap_name(name) {
            return Err(SnapdError::Transport {
                message: format!("invalid snap name: {snap}"),
            });
        }
        let socket_path = self.socket_path.clone();
        let timeouts = self.timeouts;
        let path = format!("/v2/snaps/{name}");
        let body = match component {
            Some(component) => serde_json::json!({
                "action": "install", "channel": crate::adapters::snap::install::INSTALL_CHANNEL,
                "components": [component],
            })
            .to_string(),
            None => install_body(),
        };
        let handle = gio::spawn_blocking(move || {
            blocking_start(&socket_path, timeouts, "POST", &path, &body, &cancellation)
        });
        let started = handle.await.map_err(worker_panicked)?;
        match started {
            Ok(Started::Change(change_id)) => Ok(Some(change_id)),
            Ok(Started::Sync) if component.is_some() => Ok(None),
            Ok(Started::Sync) => Err(SnapdError::Protocol {
                message: "snapd answered an install synchronously".to_owned(),
                body: String::new(),
            }),
            Err(SnapdError::Snapd {
                kind: Some(kind), ..
            }) if kind == "snap-already-installed" => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn install_components(
        &self,
        snap: &str,
        components: &[String],
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SnapdError> {
        let invalid =
            components.is_empty() || !components.iter().all(|c| is_addon_component(snap, c));
        if invalid {
            return Err(SnapdError::Transport {
                message: format!("invalid components of {snap}: {components:?}"),
            });
        }
        let body = serde_json::json!({ "action": "install", "components": components });
        let (socket_path, timeouts) = (self.socket_path.clone(), self.timeouts);
        let path = format!("/v2/snaps/{snap}");
        let handle = gio::spawn_blocking(move || {
            let body = body.to_string();
            blocking_start(&socket_path, timeouts, "POST", &path, &body, &cancellation)
        });
        match handle.await.map_err(worker_panicked)? {
            Ok(Started::Change(change_id)) => Ok(Some(change_id)),
            Ok(Started::Sync) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn remove(
        &self,
        snap: &str,
        component: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SnapdError> {
        // Only what this application offers is ever removed: an add-on, one
        // of its downloads, or a speech model whole.
        let invalid = match component {
            Some(component) => !is_addon_component(snap, component),
            None => !is_addon(snap) && ModelFamily::from_id(snap).is_none(),
        };
        if invalid {
            return Err(SnapdError::Transport {
                message: format!("not something Myna removes: {snap} {component:?}"),
            });
        }
        let body = removal_body(component);
        let (socket_path, timeouts) = (self.socket_path.clone(), self.timeouts);
        let path = format!("/v2/snaps/{snap}");
        let handle = gio::spawn_blocking(move || {
            blocking_start(&socket_path, timeouts, "POST", &path, &body, &cancellation)
        });
        match handle.await.map_err(worker_panicked)? {
            Ok(Started::Change(change_id)) => Ok(Some(change_id)),
            Ok(Started::Sync) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn change(
        &self,
        change_id: &str,
        cancellation: CancellationToken,
    ) -> Result<Activity, SnapdError> {
        if !is_valid_change_id(change_id) {
            return Err(SnapdError::Protocol {
                message: format!("refusing to read invalid change id: {change_id:?}"),
                body: String::new(),
            });
        }
        let socket_path = self.socket_path.clone();
        let timeouts = self.timeouts;
        let path = format!("/v2/changes/{change_id}");
        let handle = gio::spawn_blocking(move || {
            blocking_change(&socket_path, timeouts, &path, cancellation)
        });
        handle.await.map_err(worker_panicked)?
    }
}

#[async_trait(?Send)]
impl SnapdReads for UnixSocketSnapdClient {
    async fn installed_snaps(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<InstalledSnap>, SnapdError> {
        let socket_path = self.socket_path.clone();
        let timeouts = self.timeouts;
        let handle = gio::spawn_blocking(move || {
            blocking_read(&socket_path, timeouts, SNAPS, "the snaps", &cancellation)
        });
        handle.await.map_err(worker_panicked)?
    }

    async fn content_connections(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ContentConnections, SnapdError> {
        let socket_path = self.socket_path.clone();
        let timeouts = self.timeouts;
        let handle = gio::spawn_blocking(move || {
            blocking_read(
                &socket_path,
                timeouts,
                CONTENT_CONNECTIONS,
                "the content connections",
                &cancellation,
            )
        });
        handle.await.map_err(worker_panicked)?
    }

    async fn network_snaps(
        &self,
        cancellation: CancellationToken,
    ) -> Result<std::collections::BTreeSet<String>, SnapdError> {
        #[derive(serde::Deserialize)]
        struct Plug {
            snap: String,
        }
        #[derive(serde::Deserialize)]
        struct Connection {
            plug: Plug,
        }
        #[derive(serde::Deserialize)]
        struct Connections {
            #[serde(default)]
            established: Vec<Connection>,
        }
        let (socket_path, timeouts) = (self.socket_path.clone(), self.timeouts);
        let handle = gio::spawn_blocking(move || {
            let path = "/v2/connections?interface=network";
            blocking_read::<Connections>(
                &socket_path,
                timeouts,
                path,
                "the network connections",
                &cancellation,
            )
        });
        let connections = handle.await.map_err(worker_panicked)??;
        Ok(connections
            .established
            .into_iter()
            .map(|c| c.plug.snap)
            .collect())
    }
}

#[async_trait(?Send)]
impl RuntimeObserver for UnixSocketSnapdClient {
    async fn installed_components(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<ComponentBuild>, String> {
        SnapdReads::installed_snaps(self, cancellation)
            .await
            .map(|snaps| snaps.iter().map(ComponentBuild::from).collect())
            .map_err(|err| err.to_string())
    }

    async fn provider_standing(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ProviderStanding, String> {
        SnapdReads::content_connections(self, cancellation)
            .await
            .map(|connections| connections.standing())
            .map_err(|err| err.to_string())
    }

    async fn network_providers(
        &self,
        cancellation: CancellationToken,
    ) -> Result<std::collections::BTreeSet<String>, String> {
        SnapdReads::network_snaps(self, cancellation)
            .await
            .map_err(|err| err.to_string())
    }

    fn provider_process(&self, provider: &str) -> Option<ProcessMemory> {
        processes::provider_process(provider)
    }

    fn daemon_process(&self) -> Option<ProcessMemory> {
        processes::daemon_process()
    }

    fn provider_standing_blocking(&self) -> Result<ProviderStanding, String> {
        Self::content_connections_blocking(self)
            .map(|connections| connections.standing())
            .map_err(|err| err.to_string())
    }
}
