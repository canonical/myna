use thiserror::Error;

use async_trait::async_trait;

use crate::command::CancellationToken;
use crate::domain::{
    BackendIdentity, BackendSnapshot, BackendSurfaceError, ClientSetting, ClientSettingMetadata,
    ClientSettingValue, CommandResult, ConnectionSnapshot, ProviderStanding,
};
use crate::machine::ProcessMemory;
use crate::runtime::ComponentBuild;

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
    async fn installed_components(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ComponentBuild>, BackendSurfaceError> {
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
    /// A request to the packaging's service made as the user, such as
    /// `POST /v2/providers/myna (install, latest/edge/main)`; no status when it
    /// never answered.
    Request {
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

    pub fn request_authorization_denied(
        request: impl Into<String>,
        http_status: u16,
        message: impl Into<String>,
    ) -> Self {
        Self::AuthorizationDenied {
            step: FailedStep::Request {
                request: request.into(),
                http_status: Some(http_status),
            },
            message: message.into(),
        }
    }

    pub fn request_execution(
        request: impl Into<String>,
        http_status: Option<u16>,
        message: impl Into<String>,
    ) -> Self {
        Self::Execution {
            step: FailedStep::Request {
                request: request.into(),
                http_status,
            },
            message: message.into(),
        }
    }

    /// An operation the runtime does not offer.
    pub fn unsupported(operation: &str) -> Self {
        Self::request_execution(operation, None, "not supported here")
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

/// Read-only view of what is installed and which providers feed the daemon,
/// for UI modules that need provider standings or diagnostics without naming
/// a concrete adapter.
#[async_trait(?Send)]
pub trait RuntimeObserver: Send + Sync {
    async fn installed_components(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<ComponentBuild>, String>;

    async fn provider_standing(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ProviderStanding, String>;

    /// The providers allowed to use the network.
    async fn network_providers(
        &self,
        cancellation: CancellationToken,
    ) -> Result<std::collections::BTreeSet<String>, String>;

    /// The heaviest live process of `provider`, for Diagnostics.
    fn provider_process(&self, _provider: &str) -> Option<ProcessMemory> {
        None
    }

    /// The dictation daemon's process, for Diagnostics.
    fn daemon_process(&self) -> Option<ProcessMemory> {
        None
    }

    /// Blocking read of the standing for the Diagnostics blocking pool.
    fn provider_standing_blocking(&self) -> Result<ProviderStanding, String>;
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
