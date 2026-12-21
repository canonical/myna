//! The runtime of a Myna the system's own package manager installed and
//! configured, or one run from a tree: no snapd, no `pkexec`, no `modelctl`.
//!
//! Providers are found through the daemon's D-Bus properties and the provider
//! directories (`repository`), their settings live in
//! `$XDG_CONFIG_HOME/myna/backends/<id>.toml` (`config`), and Myna's own
//! model is the `speech-model` client setting. Restarting goes through a
//! systemd user unit the environment names (`MYNA_RESTART_UNIT`, for
//! instance `myna-desktop.service`); without one nothing restarts from here.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;

use crate::active_backend::SwitchPlan;
use crate::activity::Activity;
use crate::backend_apply::{ApplyPreview, EngineChoice};
use crate::command::{CancellationToken, CommandError, CommandRequest, CommandRunner};
use crate::domain::{CommandResult, ConfigValue};
use crate::ports::{SystemConfiguratorError, SystemConfiguratorFailure};
use crate::runtime::{PackageRuntime, RuntimeCapabilities, RuntimeKind, SetUpPlan};

pub mod config;
pub mod daemon;
pub mod defaults;
pub mod providers;
pub mod repository;

use config::BackendFiles;

/// Makes `provider` Myna's model.
pub type DefaultModelSetter = Rc<dyn Fn(&str) -> Result<(), String>>;

/// The systemd user unit that runs the daemon, if the environment names one.
pub const RESTART_UNIT_VAR: &str = "MYNA_RESTART_UNIT";

#[derive(Clone)]
pub struct NativeRuntime {
    files: BackendFiles,
    unit: Option<String>,
    runner: Arc<dyn CommandRunner>,
    default_model: Option<DefaultModelSetter>,
}

impl std::fmt::Debug for NativeRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeRuntime")
            .field("files", &self.files)
            .field("unit", &self.unit)
            .finish_non_exhaustive()
    }
}

impl Default for NativeRuntime {
    fn default() -> Self {
        Self::from_env()
    }
}

impl NativeRuntime {
    pub fn new(files: BackendFiles, unit: Option<String>, runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            files,
            unit,
            runner,
            default_model: None,
        }
    }

    /// A native runtime whose configuration is declarative: nothing here
    /// writes a file or restarts a unit.
    pub fn read_only() -> Self {
        Self::new(
            BackendFiles::new(PathBuf::from("/dev/null/myna-backends")),
            None,
            Arc::new(crate::command::GioCommandRunner),
        )
    }

    pub fn from_env() -> Self {
        let unit = std::env::var(RESTART_UNIT_VAR)
            .ok()
            .filter(|unit| !unit.is_empty());
        Self::new(
            BackendFiles::from_env(),
            unit,
            Arc::new(crate::command::GioCommandRunner),
        )
    }

    /// Switching the model sets the client setting `setter` writes.
    #[must_use]
    pub fn with_default_model(mut self, setter: DefaultModelSetter) -> Self {
        self.default_model = Some(setter);
        self
    }

    async fn systemctl(
        &self,
        verb: &str,
        unit: &str,
        cancellation: CancellationToken,
    ) -> Result<CommandResult, SystemConfiguratorError> {
        let arguments: Vec<String> = ["--user", verb, unit].map(str::to_owned).into();
        let request = CommandRequest::new("systemctl".to_owned(), arguments.clone());
        match self.runner.run(request, cancellation).await {
            Ok(output) => Ok(CommandResult::new(
                "systemctl",
                arguments,
                output.exit_status(),
                output.stdout(),
                output.stderr(),
            )),
            Err(CommandError::Cancelled) => Err(SystemConfiguratorError::Cancelled),
            Err(error) => Err(SystemConfiguratorError::request_execution(
                format!("systemctl --user {verb} {unit}"),
                None,
                error.to_string(),
            )),
        }
    }
}

fn refused(operation: &str, why: impl Into<String>) -> SystemConfiguratorFailure {
    SystemConfiguratorFailure::new(
        Vec::new(),
        SystemConfiguratorError::request_execution(operation, None, why),
    )
}

/// The server family of `provider`: `myna-whisper` is `whisper`.
fn family(provider: &str) -> &str {
    provider.strip_prefix("myna-").unwrap_or(provider)
}

/// The unit that runs `provider`'s server.
fn provider_unit(provider: &str) -> String {
    format!("myna-server@{}.service", family(provider))
}

#[async_trait(?Send)]
impl PackageRuntime for NativeRuntime {
    fn kind(&self) -> RuntimeKind {
        RuntimeKind::Native
    }

    /// Everything is installed and connected already, so there is nothing to
    /// install: choosing a model is writing Myna's own setting, offered when
    /// there is a store to write it to. Settings are written when the files
    /// take it, and the daemon restarts when a unit is named.
    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities {
            can_switch_connections: self.default_model.is_some(),
            can_configure_backends: self.files.writable(),
            can_restart_daemon: self.unit.is_some(),
            ..RuntimeCapabilities::READ_ONLY
        }
    }

    async fn switch_connection(
        &self,
        plan: &SwitchPlan,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        let Some(setter) = &self.default_model else {
            return Err(refused("switch connection", "not supported here"));
        };
        setter(plan.selected().provider()).map_err(|why| refused("switch connection", why))?;
        Ok(Vec::new())
    }

    async fn restart_daemon(
        &self,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        let Some(unit) = &self.unit else {
            return Err(SystemConfiguratorError::unsupported("restart"));
        };
        self.systemctl("restart", unit, cancellation)
            .await
            .map(|_| ())
    }

    async fn configure_backend(
        &self,
        preview: &ApplyPreview,
        cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        let provider = preview.backend().provider();
        let mut settings = preview.assignments().to_vec();
        if let Some(model) = preview.model() {
            settings.push(("model".to_owned(), ConfigValue::Text(model.to_owned())));
        }
        match preview.engine() {
            Some(EngineChoice::Auto) => settings.push(("device".to_owned(), ConfigValue::Null)),
            Some(EngineChoice::Named(engine)) => {
                settings.push(("device".to_owned(), ConfigValue::Text(engine.clone())));
            }
            None => {}
        }
        let path = self
            .files
            .write(provider, &settings)
            .map_err(|why| refused("write the backend settings", why))?;
        let mut completed = vec![CommandResult::new(
            "write",
            vec![path.to_string_lossy().into_owned()],
            Some(0),
            "",
            "",
        )];
        // A provider reads its file when it starts; one that is not running
        // takes it at its next start.
        if self.unit.is_some() {
            let restarted = self
                .systemctl("try-restart", &provider_unit(provider), cancellation)
                .await
                .map_err(|error| SystemConfiguratorFailure::new(completed.clone(), error))?;
            completed.push(restarted);
        }
        Ok(completed)
    }

    async fn set_up(
        &self,
        _plan: &SetUpPlan,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported("set up"))
    }

    async fn install_provider(
        &self,
        provider: &str,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported(provider))
    }

    async fn activity(
        &self,
        activity: &str,
        _cancellation: CancellationToken,
    ) -> Result<Activity, String> {
        Err(format!("{activity}: not supported here"))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gio::glib::MainContext;

    use super::*;
    use crate::command::{CommandOutput, FakeCommandRunner};
    use crate::domain::{ActiveBackendState, BackendIdentity, ConnectionSnapshot, StagedChange};

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        MainContext::new().block_on(future)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("myna-native-rt-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        dir
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the scripted outcomes of a fake runner are results"
    )]
    fn ok() -> Result<CommandOutput, CommandError> {
        Ok(CommandOutput::new(Some(0), "", ""))
    }

    fn preview(files: &BackendFiles, changes: &[(&str, ConfigValue)]) -> ApplyPreview {
        let backend = BackendIdentity::new("myna-whisper", "speech")
            .with_config_handle(files.path("myna-whisper").to_string_lossy());
        let staged = changes
            .iter()
            .map(|(key, value)| StagedChange::new(*key, ConfigValue::Null, value.clone()).unwrap())
            .collect();
        ApplyPreview::new(backend, staged).unwrap()
    }

    #[test]
    fn a_native_runtime_installs_and_connects_nothing() {
        let dir = scratch("offers");
        let runtime = NativeRuntime::new(
            BackendFiles::new(dir.clone()),
            None,
            Arc::new(FakeCommandRunner::default()),
        );
        assert_eq!(runtime.kind(), RuntimeKind::Native);
        let capabilities = runtime.capabilities();
        assert!(!capabilities.can_install_providers);
        assert!(!capabilities.can_switch_connections, "no store to write");
        assert!(!capabilities.can_restart_daemon);
        assert!(capabilities.can_configure_backends);
        assert_eq!(
            block_on(runtime.prerequisites(CancellationToken::new())).unwrap(),
            []
        );
        assert!(
            block_on(runtime.install_provider("myna-parakeet", CancellationToken::new())).is_err()
        );
        assert!(block_on(runtime.restart_daemon(CancellationToken::new())).is_err());
    }

    #[test]
    fn a_configuration_the_system_manages_is_shown_and_not_offered_for_editing() {
        let runtime = NativeRuntime::new(
            BackendFiles::new(PathBuf::from("/proc/myna/backends")),
            None,
            Arc::new(FakeCommandRunner::default()),
        );
        assert!(!runtime.capabilities().can_configure_backends);
    }

    #[test]
    fn applying_writes_the_backend_file_and_restarts_only_that_provider() {
        let dir = scratch("apply");
        let files = BackendFiles::new(dir.clone());
        let runner = FakeCommandRunner::scripted([ok()]);
        let runtime = NativeRuntime::new(
            files.clone(),
            Some("myna-desktop.service".into()),
            Arc::new(runner.clone()),
        );
        assert!(runtime.capabilities().can_restart_daemon);
        let completed = block_on(runtime.configure_backend(
            &preview(
                &files,
                &[
                    ("model", ConfigValue::Text("small".into())),
                    ("engine", ConfigValue::Text("gpu".into())),
                    ("streaming", ConfigValue::Boolean(true)),
                ],
            ),
            CancellationToken::new(),
        ))
        .unwrap();
        let read = files.read("myna-whisper").unwrap();
        assert_eq!(read.get("model"), Some(&ConfigValue::Text("small".into())));
        assert_eq!(read.get("device"), Some(&ConfigValue::Text("gpu".into())));
        assert_eq!(read.get("streaming"), Some(&ConfigValue::Boolean(true)));
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].executable(), "systemctl");
        assert_eq!(
            calls[0].arguments(),
            ["--user", "try-restart", "myna-server@whisper.service"]
        );
        assert_eq!(completed.len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn auto_removes_the_engine_and_no_unit_means_nothing_restarts() {
        let dir = scratch("auto");
        let files = BackendFiles::new(dir.clone());
        files
            .write(
                "myna-whisper",
                &[("device".into(), ConfigValue::Text("gpu".into()))],
            )
            .unwrap();
        let runner = FakeCommandRunner::default();
        let runtime = NativeRuntime::new(files.clone(), None, Arc::new(runner.clone()));
        block_on(runtime.configure_backend(
            &preview(&files, &[("engine", ConfigValue::Text("auto".into()))]),
            CancellationToken::new(),
        ))
        .unwrap();
        assert!(files.read("myna-whisper").unwrap().get("device").is_none());
        assert_eq!(runner.calls(), []);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_setting_the_server_would_refuse_fails_the_apply_and_writes_nothing() {
        let dir = scratch("refuse");
        let files = BackendFiles::new(dir.clone());
        let runtime =
            NativeRuntime::new(files.clone(), None, Arc::new(FakeCommandRunner::default()));
        let failure = block_on(runtime.configure_backend(
            &preview(&files, &[("colour", ConfigValue::Text("red".into()))]),
            CancellationToken::new(),
        ))
        .unwrap_err();
        assert!(failure.error().to_string().contains("colour"));
        assert!(!dir.exists());
    }

    #[test]
    fn switching_the_model_sets_the_client_setting_and_touches_no_unit() {
        let chosen = Rc::new(RefCell::new(Vec::new()));
        let runner = FakeCommandRunner::default();
        let runtime = NativeRuntime::new(
            BackendFiles::new(scratch("switch")),
            Some("myna-desktop.service".into()),
            Arc::new(runner.clone()),
        );
        let (a, b) = (
            BackendIdentity::new("myna-whisper", "speech"),
            BackendIdentity::new("myna-parakeet", "speech"),
        );
        let snapshot =
            ConnectionSnapshot::new(vec![a.clone(), b.clone()], ActiveBackendState::Connected(a));
        let plan = SwitchPlan::new(&snapshot, b).unwrap();
        assert!(block_on(runtime.switch_connection(&plan, CancellationToken::new())).is_err());
        let sink = Rc::clone(&chosen);
        let runtime = runtime.with_default_model(Rc::new(move |provider| {
            sink.borrow_mut().push(provider.to_owned());
            Ok(())
        }));
        assert!(runtime.capabilities().can_switch_connections);
        block_on(runtime.switch_connection(&plan, CancellationToken::new())).unwrap();
        assert_eq!(*chosen.borrow(), ["myna-parakeet"]);
        assert_eq!(runner.calls(), []);
    }

    #[test]
    fn the_daemon_restarts_through_the_unit_the_environment_names() {
        let runner = FakeCommandRunner::scripted([ok()]);
        let runtime = NativeRuntime::new(
            BackendFiles::new(scratch("restart")),
            Some("myna-desktop.service".into()),
            Arc::new(runner.clone()),
        );
        block_on(runtime.restart_daemon(CancellationToken::new())).unwrap();
        assert_eq!(
            runner.calls()[0].arguments(),
            ["--user", "restart", "myna-desktop.service"]
        );
    }
}
