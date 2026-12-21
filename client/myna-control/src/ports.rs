use thiserror::Error;

use async_trait::async_trait;

use crate::active_backend::SwitchPlan;
use crate::backend_apply::ApplyPreview;
use crate::command::CancellationToken;
use crate::diagnostics::InstalledSnap;
use crate::domain::{
    BackendIdentity, BackendSnapshot, BackendSurfaceError, ClientSetting, ClientSettingMetadata,
    ClientSettingValue, CommandResult, ConnectionSnapshot,
};
use crate::downloads::StoreSizes;
use crate::snap_changes::{ApplyProgress, ChangeInProgress, apply_progress};
use crate::snap_install::abort_request;

pub type ClientSettingsCallback = Box<dyn Fn(ClientSetting) + 'static>;

pub trait ClientSettingsSubscription {}

/// Where the dictation record lives, set once by the composition root.
static HISTORY_PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();

pub fn locate_history(path: Option<std::path::PathBuf>) {
    HISTORY_PATH.get_or_init(|| path);
}

pub fn history_path() -> Option<std::path::PathBuf> {
    HISTORY_PATH.get().cloned().flatten()
}

/// The keyfile of the settings the daemon reads, set once by the composition
/// root: not necessarily where this process's own environment points.
static STORE_PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();

pub fn locate_store(path: Option<std::path::PathBuf>) {
    STORE_PATH.get_or_init(|| path);
}

/// The daemon's settings, read from its store; defaults when none is known.
pub fn load_settings() -> myna_settings::Settings {
    STORE_PATH
        .get()
        .cloned()
        .flatten()
        .map_or_else(myna_settings::Settings::default, |path| {
            myna_settings::Settings::load_from(&path)
        })
}

pub trait ClientSettings {
    fn list(&self) -> Result<Vec<ClientSettingMetadata>, ClientSettingsError>;
    fn get(&self, key: &str) -> Result<ClientSettingValue, ClientSettingsError>;
    fn set(&self, key: &str, value: ClientSettingValue) -> Result<(), ClientSettingsError>;
    /// Whether the store holds a value for `key`, rather than the schema
    /// default standing in for one.
    fn has_user_value(&self, key: &str) -> Result<bool, ClientSettingsError>;
    fn subscribe(
        &self,
        callback: ClientSettingsCallback,
    ) -> Result<Box<dyn ClientSettingsSubscription>, ClientSettingsError>;
}

#[async_trait(?Send)]
pub trait BackendRepository {
    async fn installed_snaps(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<InstalledSnap>, BackendSurfaceError> {
        Ok(Vec::new())
    }

    async fn discover(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, BackendSurfaceError>;

    async fn read_snapshot(
        &self,
        backend: &BackendIdentity,
        cancellation: CancellationToken,
    ) -> BackendSnapshot;

    async fn refresh(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, BackendSurfaceError>;
}

#[async_trait(?Send)]
pub trait SystemConfigurator {
    async fn execute_backend_switch(
        &self,
        plan: &SwitchPlan,
        cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure>;

    /// Restart Myna's user service so it picks up a changed backend mount.
    async fn restart_myna(
        &self,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError>;

    async fn apply_backend_config(
        &self,
        preview: &ApplyPreview,
        cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure>;

    /// The snapd changes that have not finished yet, read as the user.
    async fn changes_in_progress(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, String> {
        Ok(Vec::new())
    }

    /// The changes snapd remembers, finished ones too, oldest first, read as
    /// the user.
    async fn finished_changes(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, String> {
        Ok(Vec::new())
    }

    /// Abort snapd's unfinished change `change_id`, as the user: snapd raises
    /// polkit's prompt itself, as for the install. The change is undone, and
    /// what follows it sees it end as such.
    async fn abort_change(
        &self,
        change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Err(SystemConfiguratorError::snapd_execution(
            abort_request(change_id),
            None,
            "not supported here".to_owned(),
        ))
    }

    /// Whether snapd's `experimental.user-daemons` flag is on, read as the
    /// user.
    async fn user_daemons_enabled(&self, cancellation: CancellationToken) -> Result<bool, String>;

    /// Run `plan` as root under one `pkexec`: snapd keeps a polkit
    /// authorization per action, and the flag, installs and connect are
    /// three, so asking snapd as the user could prompt three times. Returns
    /// once every step is done; the installs' changes can be read meanwhile.
    async fn set_up(
        &self,
        plan: &SetUpPlan,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError>;

    /// Restart the add-on `snap`'s services as root under one `pkexec`, for
    /// one whose service gave up (systemd's start limit) and that nothing
    /// else starts again.
    async fn restart_service(
        &self,
        snap: &str,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Err(SystemConfiguratorError::snapd_execution(
            crate::snap_install::components_request(snap),
            None,
            "not supported here".to_owned(),
        ))
    }

    /// Start installing `snap` from the deb's channel, as the user: snapd
    /// raises polkit's prompt itself. The change it started, none when it is
    /// installed already, whatever channel it follows. A curated speech model
    /// may use `snap+component` to install both in this same authorized change.
    async fn install_snap(
        &self,
        snap: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError>;

    /// Start installing `components` of the installed `snap`, as the user:
    /// snapd raises polkit's prompt itself. The change it started, none when
    /// they are installed already.
    async fn install_components(
        &self,
        snap: &str,
        _components: &[String],
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        Err(SystemConfiguratorError::snapd_execution(
            crate::snap_install::components_request(snap),
            None,
            "not supported here".to_owned(),
        ))
    }

    /// Start removing the add-on `snap`, or only its `component`, as the
    /// user. The change it started, none when snapd is done already.
    async fn remove_addon(
        &self,
        snap: &str,
        _component: Option<&str>,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        Err(SystemConfiguratorError::snapd_execution(
            crate::snap_install::components_request(snap),
            None,
            "not supported here".to_owned(),
        ))
    }

    /// The store's download sizes of Myna's app and speech models.
    async fn download_sizes(&self) -> Result<StoreSizes, String> {
        Err("not supported here".to_owned())
    }

    /// One snapd change as it stands now, read as the user.
    async fn snap_change(
        &self,
        change_id: &str,
        cancellation: CancellationToken,
    ) -> Result<ChangeInProgress, String>;

    /// What snapd is doing on `backend_snap` now, while an apply runs; none
    /// when it is doing nothing there or cannot be read.
    async fn apply_progress(
        &self,
        backend_snap: &str,
        cancellation: CancellationToken,
    ) -> Option<ApplyProgress> {
        let changes = self.changes_in_progress(cancellation).await.ok()?;
        apply_progress(&changes, backend_snap)
    }
}

/// What one privileged set-up does, in order: turn snapd's
/// `experimental.user-daemons` flag on, install each snap from the deb's
/// channel (a text provider's as `snap+component`), then connect
/// `myna:backend` to a model's or a text provider's slot. The connect does
/// not wait on snapd's auto-connect, which a bare machine was seen to skip.
/// A snap installed already is left on whatever channel it follows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetUpPlan {
    pub flag: bool,
    pub installs: Vec<String>,
    pub connect: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemConfiguratorFailure {
    completed: Vec<CommandResult>,
    error: SystemConfiguratorError,
}

impl SystemConfiguratorFailure {
    pub fn new(completed: Vec<CommandResult>, error: SystemConfiguratorError) -> Self {
        Self { completed, error }
    }

    pub fn completed(&self) -> &[CommandResult] {
        &self.completed
    }

    pub fn error(&self) -> &SystemConfiguratorError {
        &self.error
    }

    pub fn into_parts(self) -> (Vec<CommandResult>, SystemConfiguratorError) {
        (self.completed, self.error)
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ClientSettingsError {
    #[error("GSettings schema {schema_id} is unavailable. {guidance}")]
    SchemaUnavailable {
        schema_id: &'static str,
        guidance: &'static str,
    },
    #[error("settings key is not declared by the schema: {key}")]
    UnknownKey { key: String },
    #[error("settings key is not writable: {key}")]
    NotWritable { key: String },
    #[error("invalid value for {key}: {message}")]
    InvalidValue { key: String, message: String },
    #[error("cannot open the Myna settings store: {message}")]
    StoreUnavailable { message: String },
}

/// The privileged step a failure report names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailedStep {
    /// A process run directly or under `pkexec`.
    Command {
        executable: String,
        arguments: Vec<String>,
        exit_status: Option<i32>,
        stderr: String,
    },
    /// A request to snapd's REST API made as the user, such as
    /// `POST /v2/snaps/myna (install, latest/edge/main)`; no
    /// status when snapd never answered.
    Snapd {
        request: String,
        http_status: Option<u16>,
    },
    /// A method call on the session bus, such as
    /// `org.gnome.Shell.Extensions.EnableExtension("myna-shell@canonical.com")`.
    DBus { call: String },
    /// A write to the user's `GSettings`, named as schema and key, such as
    /// `org.gnome.shell enabled-extensions`.
    Setting { key: String },
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum SystemConfiguratorError {
    #[error("privileged configuration was cancelled")]
    Cancelled,
    #[error("authorization denied: {message}")]
    AuthorizationDenied { step: FailedStep, message: String },
    #[error("the model rejected the requested values: {message}")]
    ValuesRejected { step: FailedStep, message: String },
    #[error("privileged configuration failed: {message}")]
    Execution { step: FailedStep, message: String },
}

impl SystemConfiguratorError {
    pub fn authorization_denied(
        executable: impl Into<String>,
        arguments: Vec<String>,
        exit_status: Option<i32>,
        stderr: impl Into<String>,
    ) -> Self {
        let (step, message) = command_failure(
            executable,
            arguments,
            exit_status,
            stderr,
            "authorization denied",
        );
        Self::AuthorizationDenied { step, message }
    }

    pub fn values_rejected(
        executable: impl Into<String>,
        arguments: Vec<String>,
        exit_status: Option<i32>,
        stderr: impl Into<String>,
    ) -> Self {
        let (step, message) = command_failure(
            executable,
            arguments,
            exit_status,
            stderr,
            "the model rejected the requested values",
        );
        Self::ValuesRejected { step, message }
    }

    pub fn execution(
        executable: impl Into<String>,
        arguments: Vec<String>,
        exit_status: Option<i32>,
        stderr: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Execution {
            step: FailedStep::Command {
                executable: executable.into(),
                arguments,
                exit_status,
                stderr: stderr.into(),
            },
            message: message.into(),
        }
    }

    pub fn snapd_authorization_denied(
        request: impl Into<String>,
        http_status: u16,
        message: impl Into<String>,
    ) -> Self {
        Self::AuthorizationDenied {
            step: FailedStep::Snapd {
                request: request.into(),
                http_status: Some(http_status),
            },
            message: message.into(),
        }
    }

    pub fn snapd_execution(
        request: impl Into<String>,
        http_status: Option<u16>,
        message: impl Into<String>,
    ) -> Self {
        Self::Execution {
            step: FailedStep::Snapd {
                request: request.into(),
                http_status,
            },
            message: message.into(),
        }
    }

    pub fn dbus_execution(call: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Execution {
            step: FailedStep::DBus { call: call.into() },
            message: message.into(),
        }
    }

    pub fn setting_execution(key: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Execution {
            step: FailedStep::Setting { key: key.into() },
            message: message.into(),
        }
    }

    /// The step that failed; none for a cancellation.
    pub fn step(&self) -> Option<&FailedStep> {
        match self {
            Self::Cancelled => None,
            Self::AuthorizationDenied { step, .. }
            | Self::ValuesRejected { step, .. }
            | Self::Execution { step, .. } => Some(step),
        }
    }
}

/// Read-only view of snapd's installed snaps and content connections for UI
/// modules that need provider standings or diagnostics without naming a
/// concrete snapd adapter.
#[async_trait(?Send)]
pub trait SnapdObserver: Send + Sync {
    async fn installed_snaps(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<InstalledSnap>, String>;

    async fn content_connections(
        &self,
        cancellation: CancellationToken,
    ) -> Result<crate::domain::ContentConnections, String>;

    async fn network_snaps(
        &self,
        cancellation: CancellationToken,
    ) -> Result<std::collections::BTreeSet<String>, String>;

    /// Blocking read of content connections for the Diagnostics blocking pool.
    fn content_connections_blocking(&self) -> Result<crate::domain::ContentConnections, String>;
}

/// A failed command whose message is its stderr, or `fallback` when it
/// printed nothing.
fn command_failure(
    executable: impl Into<String>,
    arguments: Vec<String>,
    exit_status: Option<i32>,
    stderr: impl Into<String>,
    fallback: &str,
) -> (FailedStep, String) {
    let stderr = stderr.into();
    let message = if stderr.trim().is_empty() {
        fallback.to_owned()
    } else {
        stderr.trim().to_owned()
    };
    (
        FailedStep::Command {
            executable: executable.into(),
            arguments,
            exit_status,
            stderr,
        },
        message,
    )
}
