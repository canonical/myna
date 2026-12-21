//! The packaging port: what Settings asks of whatever installed Myna.
//!
//! Settings and the `myna` CLI never name a package manager. They ask a
//! [`PackageRuntime`] to install or remove a provider, connect one to the
//! daemon, change a backend's settings or restart the daemon, and read what
//! it [`RuntimeCapabilities`] say is possible before offering any of it. The
//! adapters (`adapters::snap` today) hold every command, protocol and unit
//! name that makes it so.

use async_trait::async_trait;

use crate::active_backend::SwitchPlan;
use crate::activity::{Activity, ApplyProgress, apply_progress};
use crate::backend_apply::ApplyPreview;
use crate::command::CancellationToken;
use crate::domain::CommandResult;
use crate::downloads::StoreSizes;
use crate::onboarding::ComponentId;
use crate::ports::{FailedStep, SystemConfiguratorError, SystemConfiguratorFailure};
use crate::provider_install::ChangeFailure;

/// The packaging an adapter serves, as the daemon names its own.
pub use myna_core::packaging::Kind as RuntimeKind;

/// What a runtime can do, declared up front so that a surface offers only
/// what works instead of failing when pressed.
#[expect(
    clippy::struct_excessive_bools,
    reason = "one independent yes or no per capability"
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuntimeCapabilities {
    /// Providers and their components can be installed and removed from
    /// Settings.
    pub can_install_providers: bool,
    /// Which providers feed the daemon can be changed from Settings.
    pub can_switch_connections: bool,
    /// Backends' own settings (engine, model, options) can be written.
    pub can_configure_backends: bool,
    /// Settings can restart the daemon so it picks a change up.
    pub can_restart_daemon: bool,
    /// Settings and the daemon are packaged apart and update on their own,
    /// so their versions can differ.
    pub has_version_skew: bool,
}

impl RuntimeCapabilities {
    /// Everything on: a runtime that installs, connects, configures and
    /// restarts, with Settings and the daemon updating apart.
    pub const ALL: Self = Self {
        can_install_providers: true,
        can_switch_connections: true,
        can_configure_backends: true,
        can_restart_daemon: true,
        has_version_skew: true,
    };

    /// A runtime that is only read: what is installed shows, nothing acts.
    pub const READ_ONLY: Self = Self {
        can_install_providers: false,
        can_switch_connections: false,
        can_configure_backends: false,
        can_restart_daemon: false,
        has_version_skew: false,
    };
}

/// Something a runtime needs before Myna's services can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Prerequisite {
    /// The package manager's support for services that run as the user.
    UserServices,
}

/// One prerequisite and whether it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrerequisiteState {
    pub prerequisite: Prerequisite,
    pub met: bool,
}

/// One installed piece of Myna as the runtime knows it, for Diagnostics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComponentBuild {
    pub name: String,
    pub packaging: RuntimeKind,
    pub version: String,
    /// What else the runtime says of it, such as a revision.
    pub detail: Option<String>,
    /// The channel it follows for updates, where the runtime has any.
    pub channel: Option<String>,
}

impl ComponentBuild {
    /// What a bug report names the build by: `0.3.2 (rev 30, latest/stable)`.
    pub fn build(&self) -> String {
        let detail: Vec<&str> = [self.detail.as_deref(), self.channel.as_deref()]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect();
        match (self.version.is_empty(), detail.is_empty()) {
            (_, true) => self.version.clone(),
            (true, false) => format!("({})", detail.join(", ")),
            (false, false) => format!("{} ({})", self.version, detail.join(", ")),
        }
    }
}

/// The operations behind Settings' controls. A default body is an operation
/// the runtime does not offer; its capability says so first.
#[async_trait(?Send)]
pub trait PackageRuntime {
    /// The packaging this runtime serves.
    fn kind(&self) -> RuntimeKind;

    /// What it can do.
    fn capabilities(&self) -> RuntimeCapabilities;

    /// The channel its builds follow for updates, where it has any: what a
    /// Diagnostics report compares each installed build's channel against.
    fn update_channel(&self) -> Option<String> {
        None
    }

    /// How a failure report names the request that installs `provider`.
    fn install_request(&self, provider: &str) -> String {
        format!("install {provider}")
    }

    /// How a failure report names the read of the activity `id`.
    fn activity_request(&self, id: &str) -> String {
        format!("read {id}")
    }

    /// The journal line for an install that failed on its source's side, such
    /// as a store that did not answer: when `retrying`, only for a failure
    /// that asking again may fix. None for any other failure.
    fn failure_evidence(
        &self,
        _error: &SystemConfiguratorError,
        _provider: &str,
        _retrying: bool,
    ) -> Option<String> {
        None
    }

    /// The cause of a failed install, when the runtime can name one that
    /// needs its own words anywhere it shows.
    fn install_failure_cause(&self, _error: &SystemConfiguratorError) -> Option<String> {
        None
    }

    /// The line that stays under the install button after a failed set-up:
    /// what failed, then what to do about the cause in `error`.
    fn install_failure_note(&self, heading: &str, _error: &SystemConfiguratorError) -> String {
        generic_install_failure_note(heading)
    }

    /// The same line for an install followed from elsewhere that ended as
    /// `failure`; the runtime reads its own words in the report.
    fn followed_failure_note(&self, heading: &str, _failure: &ChangeFailure) -> String {
        generic_install_failure_note(heading)
    }

    /// The onboarding component a failed set-up step belongs to.
    fn failed_set_up_step(&self, _step: Option<&FailedStep>) -> ComponentId {
        ComponentId::UserServices
    }

    /// Connect the selected provider to the daemon, dropping stray
    /// connections, then restart the daemon so it sees the change.
    async fn switch_connection(
        &self,
        plan: &SwitchPlan,
        cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure>;

    /// Restart Myna's user service so it picks up a changed backend mount.
    async fn restart_daemon(
        &self,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError>;

    async fn configure_backend(
        &self,
        preview: &ApplyPreview,
        cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure>;

    /// The the runtime changes that have not finished yet, read as the user.
    async fn activity_in_progress(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<Activity>, String> {
        Ok(Vec::new())
    }

    /// The changes the runtime remembers, finished ones too, oldest first, read as
    /// the user.
    async fn finished_activity(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<Activity>, String> {
        Ok(Vec::new())
    }

    /// Abort the runtime's unfinished change `change_id`, as the user: the runtime raises
    /// polkit's prompt itself, as for the install. The change is undone, and
    /// what follows it sees it end as such.
    async fn abort_activity(
        &self,
        change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported(&format!(
            "abort {change_id}"
        )))
    }

    /// What the runtime needs before Myna's services can run, and whether
    /// each is met. Empty where it needs nothing.
    async fn prerequisites(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<PrerequisiteState>, String> {
        Ok(Vec::new())
    }

    /// Run `plan` as root under one `pkexec`: the runtime keeps a polkit
    /// authorization per action, and the flag, installs and connect are
    /// three, so asking the runtime as the user could prompt three times. Returns
    /// once every step is done; the installs' changes can be read meanwhile.
    async fn set_up(
        &self,
        plan: &SetUpPlan,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError>;

    /// Restart the add-on `provider`'s services as root under one `pkexec`, for
    /// one whose service gave up (systemd's start limit) and that nothing
    /// else starts again.
    async fn restart_provider(
        &self,
        provider: &str,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported(provider))
    }

    /// Start installing `provider` from the deb's channel, as the user: the runtime
    /// raises polkit's prompt itself. The change it started, none when it is
    /// installed already, whatever channel it follows. A curated speech model
    /// may use `provider+component` to install both in this same authorized change.
    async fn install_provider(
        &self,
        provider: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError>;

    /// Start installing `components` of the installed `provider`, as the user:
    /// the runtime raises polkit's prompt itself. The change it started, none when
    /// they are installed already.
    async fn install_components(
        &self,
        provider: &str,
        _components: &[String],
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported(provider))
    }

    /// Start removing the add-on `provider`, or only its `component`, as the
    /// user. The change it started, none when the runtime is done already.
    async fn remove_provider(
        &self,
        provider: &str,
        _component: Option<&str>,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported(provider))
    }

    /// The store's download sizes of Myna's app and speech models.
    async fn download_sizes(&self) -> Result<StoreSizes, String> {
        Err("not supported here".to_owned())
    }

    /// One the runtime change as it stands now, read as the user.
    async fn activity(
        &self,
        change_id: &str,
        cancellation: CancellationToken,
    ) -> Result<Activity, String>;

    /// What the runtime is doing on `backend_provider` now, while an apply runs; none
    /// when it is doing nothing there or cannot be read.
    async fn apply_progress(
        &self,
        backend_provider: &str,
        cancellation: CancellationToken,
    ) -> Option<ApplyProgress> {
        let changes = self.activity_in_progress(cancellation).await.ok()?;
        apply_progress(&changes, backend_provider)
    }
}

/// A failure line for a runtime that knows no cause.
pub fn generic_install_failure_note(heading: &str) -> String {
    // TRANSLATORS: {failure} is what failed, such as "Installing the speech-to-text model failed", and {advice} what to do about it.
    gettextrs::gettext("{failure}. {advice}")
        .replace("{failure}", heading)
        .replace(
            "{advice}",
            &gettextrs::gettext(
                "Try again with the button above. If it fails again, the log has the details.",
            ),
        )
}

/// What one privileged set-up does, in order: meet the runtime's
/// prerequisites, install each provider (a text provider's as
/// `provider+component`), then connect a model's or a text provider's
/// slot to the daemon. A provider installed already is left as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetUpPlan {
    pub prerequisites: bool,
    pub installs: Vec<String>,
    pub connect: Option<String>,
}
