use std::path::PathBuf;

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
use crate::snap_changes::{apply_progress, ApplyProgress, ChangeInProgress};
use crate::snap_install::abort_request;

pub type ClientSettingsCallback = Box<dyn Fn(ClientSetting) + 'static>;

pub trait ClientSettingsSubscription {}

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
    /// installed already, whatever channel it follows.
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
    /// A write to the user's GSettings, named as schema and key, such as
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

/// A speech backend as the confined Settings app finds it under the snap's
/// `backend` plug: the share snapd mounted, the snap behind it, and the
/// socket its `provider.env` names. A share whose server is not up is still
/// a provider: its model is what the user installs next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderRef {
    /// `SNAP_NAME` of the provider.
    pub snap: String,
    /// The mounted share, `$SNAP_DATA/backend/<entry>`.
    pub share: PathBuf,
    /// The socket the share declares, whether or not it is live; `None` when
    /// the share declares no Unix socket.
    pub socket: Option<PathBuf>,
}

/// What a provider says about one model, in the states the Settings UI
/// distinguishes. There is no percentage in v1, so every state in flight is
/// indeterminate; the operation it is in still matters, because removing is
/// not downloading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelState {
    Absent,
    Downloading,
    Installing,
    Removing,
    Ready,
    Error,
    Unknown,
}

/// Which operation a [`ModelState::Error`] answers for. The provider's
/// `remove_failed` is a failed removal; every other error is an install or a
/// state Myna could not reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelFailure {
    Install,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderModel {
    /// The component id install and remove accept.
    pub id: String,
    pub name: String,
    pub state: ModelState,
    /// The installed size, when the provider reports one.
    pub bytes: Option<u64>,
    /// The provider's own message, set with [`ModelState::Error`].
    pub message: Option<String>,
    /// Which operation the message answers for, set with the message.
    pub failure: Option<ModelFailure>,
}

/// One provider's answer: the model it serves, and every model it offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderStatus {
    pub state: ModelState,
    /// The id of the model the provider serves.
    pub model: Option<String>,
    /// The engine it runs, where the provider names one.
    pub engine: Option<String>,
    /// The served model's message, set with [`ModelState::Error`].
    pub message: Option<String>,
    /// Which operation the served model's message answers for.
    pub failure: Option<ModelFailure>,
    pub models: Vec<ProviderModel>,
}

/// How long the provider's own authorization (polkit) prompt may wait for a
/// person. A request sent inside this window may still be authorized after
/// the client stops hearing about it, so the card keeps its operation
/// pending for a grace period beyond it instead of sending a second one.
pub const AUTHORIZATION_WINDOW: std::time::Duration = std::time::Duration::from_secs(120);

/// What asking to install or remove came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelDecision {
    /// The provider accepted the request (or was already in that state).
    /// Poll [`ModelProvider::status`] for the outcome.
    Accepted,
    /// The request was sent, but no reply arrived within the authorization
    /// budget. The provider may still act on it: poll status, and do not
    /// send another until the state moves or the authorization window has
    /// certainly elapsed.
    Unconfirmed,
}

/// Why a provider could not answer. The detail stays in the log; the UI
/// speaks [`ModelProviderError::message`].
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum ModelProviderError {
    #[error("the speech backend is not running")]
    Unreachable,
    #[error("the speech backend refused the request")]
    Refused,
    #[error("the speech backend answered something Myna Settings does not understand")]
    Protocol,
    #[error("the speech backend did not answer in time")]
    Timeout,
    #[error("the request was cancelled")]
    Cancelled,
}

impl ModelProviderError {
    /// What the model card says about this failure.
    pub fn message(&self) -> String {
        match self {
            Self::Unreachable => gettextrs::gettext("The speech model is not running."),
            Self::Refused => gettextrs::gettext("The speech model refused the request."),
            Self::Protocol => {
                gettextrs::gettext("Myna Settings does not understand the speech model's answer.")
            }
            Self::Timeout => gettextrs::gettext("The speech model did not answer in time."),
            Self::Cancelled => gettextrs::gettext("The request was cancelled."),
        }
    }
}

/// The speech backend's model management, over its `inference-provider`
/// socket. Nothing here runs `snap`, `snapctl`, `pkexec` or talks to snapd:
/// installing and removing a model is the provider's privileged work, asked
/// for by the user and authorized by polkit in the provider's own snap.
#[async_trait(?Send)]
pub trait ModelProvider {
    /// Every speech provider under the snap's `backend` plug, connected but
    /// not necessarily serving.
    fn scan(&self) -> Vec<ProviderRef>;

    /// The provider's current state. Pollable: every call re-reads the
    /// component state, so a model installed out of band flips to
    /// [`ModelState::Ready`].
    async fn status(
        &self,
        provider: &ProviderRef,
        cancellation: CancellationToken,
    ) -> Result<ProviderStatus, ModelProviderError>;

    /// Ask the provider to install `model`; accepted means started, not
    /// installed, so poll [`ModelProvider::status`] afterwards. A reply that
    /// does not arrive inside the authorization budget is
    /// [`ModelDecision::Unconfirmed`], never a second request.
    async fn install(
        &self,
        provider: &ProviderRef,
        model: &str,
        cancellation: CancellationToken,
    ) -> Result<ModelDecision, ModelProviderError>;

    /// Ask the provider to remove `model`; like install, accepted means
    /// started.
    async fn remove(
        &self,
        provider: &ProviderRef,
        model: &str,
        cancellation: CancellationToken,
    ) -> Result<ModelDecision, ModelProviderError>;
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
