//! The backends of a native install, read from the daemon's D-Bus properties
//! and the provider directories, and the observer over the same sources.
//! Nothing here asks a package manager.

use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use myna_core::provider_env::ROLE_SPEECH;

use super::config::BackendFiles;
use super::daemon::{self, DaemonReads, Served};
use super::defaults;
use super::providers::{self, ProviderDirs};
use crate::command::{CancellationToken, CommandRunner, GioCommandRunner};
use crate::domain::{
    ActiveBackendState, BackendIdentity, BackendSnapshot, BackendStatus, BackendSurface,
    BackendSurfaceError, ConfigValue, ConnectionSnapshot, EngineOption, EngineOptions, ModelOption,
    ModelOptions, ProviderStanding, ServiceHealth, ServiceState,
};
use crate::machine::{ProcessMemory, heaviest_process};
use crate::onboarding::CLIENT_COMPONENT;
use crate::ports::{BackendRepository, RuntimeObserver};
use crate::runtime::{ComponentBuild, RuntimeKind};

/// The slot name of a speech provider's one connection.
const SLOT: &str = "speech";

/// Where a native install's providers and settings are.
#[derive(Clone)]
pub struct Sources {
    pub daemon: Arc<dyn DaemonReads>,
    pub dirs: ProviderDirs,
    pub files: BackendFiles,
    /// Runs the provider's server for its defaults.
    pub runner: Arc<dyn CommandRunner>,
}

impl std::fmt::Debug for Sources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sources")
            .field("dirs", &self.dirs)
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

impl Sources {
    pub fn from_env() -> Self {
        Self {
            daemon: Arc::new(daemon::BusDaemon),
            dirs: ProviderDirs::from_env(),
            files: BackendFiles::from_env(),
            runner: Arc::new(GioCommandRunner),
        }
    }

    fn published_speech(&self) -> Vec<String> {
        providers::scan(&self.dirs)
            .into_iter()
            .filter(|p| p.role == ROLE_SPEECH)
            .map(|p| p.id)
            .collect()
    }

    /// The speech providers on the machine and those the daemon is
    /// connected to. A daemon that has not scanned (not running, or not asked
    /// yet) has connected to nothing it can tell of, so every published
    /// provider stands for what it will connect to.
    fn standing(&self, served: &Served) -> (Vec<String>, Vec<String>) {
        let mut all: Vec<String> = served.speech().map(str::to_owned).collect();
        for id in self.published_speech() {
            if !all.contains(&id) {
                all.push(id);
            }
        }
        let connected = if served.scanned {
            served.speech().map(str::to_owned).collect()
        } else {
            all.clone()
        };
        (all, connected)
    }
}

pub struct NativeBackendRepository {
    sources: Sources,
    preferred: Option<super::super::PreferredModel>,
}

impl std::fmt::Debug for NativeBackendRepository {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeBackendRepository")
            .field("sources", &self.sources)
            .finish_non_exhaustive()
    }
}

impl NativeBackendRepository {
    pub fn new(sources: Sources) -> Self {
        Self {
            sources,
            preferred: None,
        }
    }

    #[must_use]
    pub fn preferring(mut self, preferred: super::super::PreferredModel) -> Self {
        self.preferred = Some(preferred);
        self
    }
}

fn identity(provider: &str) -> BackendIdentity {
    BackendIdentity::new(provider, SLOT)
}

#[async_trait(?Send)]
impl BackendRepository for NativeBackendRepository {
    async fn installed_components(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ComponentBuild>, BackendSurfaceError> {
        Ok(components(
            &daemon::read(self.sources.daemon.as_ref()).await,
        ))
    }

    async fn discover(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, BackendSurfaceError> {
        let served = daemon::read(self.sources.daemon.as_ref()).await;
        let (all, connected) = self.sources.standing(&served);
        let connected: Vec<BackendIdentity> = connected.iter().map(|id| identity(id)).collect();
        let state = match connected.as_slice() {
            [] => ActiveBackendState::Disconnected,
            [one] => ActiveBackendState::Connected(one.clone()),
            _ => ActiveBackendState::MultiplyConnected(connected),
        };
        let preferred = self.preferred.as_ref().and_then(|preferred| preferred());
        Ok(
            ConnectionSnapshot::new(all.iter().map(|id| identity(id)).collect(), state)
                .prefer(preferred.as_deref()),
        )
    }

    async fn read_snapshot(
        &self,
        backend: &BackendIdentity,
        _cancellation: CancellationToken,
    ) -> BackendSnapshot {
        let served = daemon::read(self.sources.daemon.as_ref()).await;
        let provider = backend.provider();
        let path = self.sources.files.path(provider);
        let mut snapshot = BackendSnapshot::empty(
            backend
                .clone()
                .with_config_handle(path.to_string_lossy().into_owned()),
        );
        match self.sources.files.read(provider) {
            Ok(mut configuration) => {
                if let Some(ConfigValue::Text(model)) = configuration.get("model") {
                    snapshot.set_models(ModelOptions {
                        active: Some(model.clone()),
                        options: vec![ModelOption {
                            name: model.clone(),
                        }],
                    });
                }
                let device = match configuration.get("device") {
                    Some(ConfigValue::Text(device)) => Some(device.clone()),
                    _ => None,
                };
                if let Some(offered) = served.engines.iter().find(|e| e.provider == provider) {
                    snapshot.set_engines(EngineOptions {
                        active: device,
                        options: offered
                            .engines()
                            .into_iter()
                            .map(|name| EngineOption {
                                name,
                                compatible: true,
                                keys: Vec::new(),
                            })
                            .collect(),
                    });
                }
                if let Some(defaults) = defaults::read(self.sources.runner.as_ref(), provider).await
                {
                    for (key, value) in defaults {
                        configuration.values.entry(key).or_insert(value);
                    }
                }
                snapshot.set_backend_configuration(configuration);
            }
            Err(message) => snapshot.add_error(BackendSurfaceError::new(
                BackendSurface::ModelctlConfig,
                message,
                "",
            )),
        }
        let said = served
            .features
            .speech
            .iter()
            .find(|speech| speech.provider == provider);
        snapshot.set_device(said.and_then(|speech| speech.device.clone()));
        let notices = said
            .and_then(|speech| speech.npu_refused.as_deref())
            .map(npu_notice)
            .into_iter()
            .collect();
        // A provider with a listening socket is up: a socket-activated one
        // sleeps until its first connection and still answers.
        let up = served
            .features
            .speech
            .iter()
            .any(|f| f.provider == provider && f.answered)
            || self
                .sources
                .published_speech()
                .iter()
                .any(|published| published == provider);
        snapshot.set_status(BackendStatus {
            services: vec![ServiceHealth {
                name: "provider".to_owned(),
                state: if up {
                    ServiceState::Active
                } else {
                    ServiceState::Inactive
                },
            }],
            notices,
        });
        snapshot
    }

    async fn refresh(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, BackendSurfaceError> {
        self.discover(cancellation).await
    }
}

/// What a page says of a backend set up for the NPU that runs without it.
fn npu_notice(reason: &str) -> String {
    // TRANSLATORS: {reason} is the speech server's own words, in English.
    gettextrs::gettext("Not using the NPU: {reason}").replace("{reason}", reason)
}

fn components(served: &Served) -> Vec<ComponentBuild> {
    let mut builds = vec![ComponentBuild {
        name: CLIENT_COMPONENT.to_owned(),
        packaging: RuntimeKind::Native,
        version: env!("MYNA_VERSION").to_owned(),
        ..ComponentBuild::default()
    }];
    builds.extend(served.features.speech.iter().map(|f| ComponentBuild {
        name: f.provider.clone(),
        packaging: RuntimeKind::Native,
        version: f.version.clone().unwrap_or_default(),
        ..ComponentBuild::default()
    }));
    builds
}

/// What a native install's daemon and provider directories say, for the
/// surfaces that show standings and Diagnostics.
#[derive(Debug)]
pub struct NativeObserver {
    sources: Sources,
}

impl NativeObserver {
    pub fn new(sources: Sources) -> Self {
        Self { sources }
    }

    fn standing_of(&self, served: &Served) -> ProviderStanding {
        let (_, connected) = self.sources.standing(served);
        ProviderStanding::new(connected.iter().cloned().collect(), connected)
            .with_default_speech(served.features.default_speech.clone())
    }
}

#[async_trait(?Send)]
impl RuntimeObserver for NativeObserver {
    async fn installed_components(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ComponentBuild>, String> {
        Ok(components(
            &daemon::read(self.sources.daemon.as_ref()).await,
        ))
    }

    async fn provider_standing(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<ProviderStanding, String> {
        Ok(self.standing_of(&daemon::read(self.sources.daemon.as_ref()).await))
    }

    async fn network_providers(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<BTreeSet<String>, String> {
        Ok(BTreeSet::new())
    }

    fn provider_process(&self, provider: &str) -> Option<ProcessMemory> {
        provider_process_in(Path::new("/proc"), provider)
    }

    fn daemon_process(&self) -> Option<ProcessMemory> {
        daemon_process_in(Path::new("/proc"))
    }

    fn provider_standing_blocking(&self) -> Result<ProviderStanding, String> {
        Ok(self.standing_of(&daemon::read_blocking(self.sources.daemon.as_ref())))
    }
}

fn provider_process_in(proc: &Path, provider: &str) -> Option<ProcessMemory> {
    let wanted = format!("--provider-id\0{provider}\0");
    heaviest_process(proc, |cmdline| cmdline.contains(&wanted))
}

fn daemon_process_in(proc: &Path) -> Option<ProcessMemory> {
    heaviest_process(proc, |cmdline| {
        let program = cmdline.split('\0').next().unwrap_or_default();
        Path::new(program)
            .file_name()
            .is_some_and(|name| name == "myna-desktop")
    })
}

/// A shared repository, as the composition root hands it out.
pub fn repository(
    sources: Sources,
    preferred: Option<super::super::PreferredModel>,
) -> Rc<NativeBackendRepository> {
    let repository = NativeBackendRepository::new(sources);
    Rc::new(match preferred {
        Some(preferred) => repository.preferring(preferred),
        None => repository,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gio::glib::MainContext;

    use super::super::daemon::fake::FakeDaemon;
    use super::*;
    use crate::command::{CommandOutput, FakeCommandRunner};

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        MainContext::new().block_on(future)
    }

    struct Rig {
        root: PathBuf,
        sources: Sources,
    }

    impl Rig {
        fn new(name: &str, daemon: FakeDaemon) -> Self {
            let root = std::env::temp_dir()
                .join(format!("myna-native-repo-{name}-{}", std::process::id()));
            drop(std::fs::remove_dir_all(&root));
            std::fs::create_dir_all(&root).unwrap();
            let sources = Sources {
                daemon: Arc::new(daemon),
                dirs: ProviderDirs::new(vec![root.join("run")]),
                files: BackendFiles::new(root.join("backends")),
                runner: Arc::new(FakeCommandRunner::default()),
            };
            Self { root, sources }
        }

        fn publish(&self, id: &str, role: &str) {
            let share = self.root.join("run").join(id);
            std::fs::create_dir_all(&share).unwrap();
            std::fs::write(
                share.join("provider.env"),
                format!("PROVIDER_ID={id}\nROLE={role}\n"),
            )
            .unwrap();
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.root));
        }
    }

    fn running(speech: &[&str]) -> FakeDaemon {
        let features: Vec<String> = speech
            .iter()
            .map(|id| format!(r#"{{"provider":"{id}","answered":true,"version":"0.4.0"}}"#))
            .collect();
        let mut daemon = FakeDaemon::default();
        daemon.0.insert(
            "Features",
            format!(
                r#"{{"speech":[{}],"diarization":false}}"#,
                features.join(",")
            ),
        );
        daemon
    }

    #[test]
    fn the_daemons_connections_are_the_backends_and_nothing_asks_a_package_manager() {
        let rig = Rig::new("connected", running(&["myna-whisper", "myna-parakeet"]));
        rig.publish("myna-whisper", "speech");
        rig.publish("myna-diarization", "diarization");
        let repository = NativeBackendRepository::new(rig.sources.clone());
        let snapshot = block_on(repository.discover(CancellationToken::new())).unwrap();
        let providers: Vec<&str> = snapshot
            .backends()
            .iter()
            .map(BackendIdentity::provider)
            .collect();
        assert_eq!(providers, ["myna-whisper", "myna-parakeet"]);
        assert_eq!(snapshot.connected().len(), 2);
        let preferring = NativeBackendRepository::new(rig.sources.clone())
            .preferring(Box::new(|| Some("myna-parakeet".to_owned())));
        let snapshot = block_on(preferring.discover(CancellationToken::new())).unwrap();
        assert_eq!(
            snapshot.active_state(),
            ActiveBackendState::Connected(identity("myna-parakeet"))
        );
    }

    #[test]
    fn a_daemon_not_yet_asked_is_read_as_one_connected_to_what_is_published() {
        let mut daemon = FakeDaemon::default();
        daemon.0.insert("Features", String::new());
        let rig = Rig::new("unscanned", daemon);
        rig.publish("myna-whisper", "speech");
        let repository = NativeBackendRepository::new(rig.sources.clone());
        let snapshot = block_on(repository.discover(CancellationToken::new())).unwrap();
        assert_eq!(
            snapshot.active_state(),
            ActiveBackendState::Connected(identity("myna-whisper"))
        );
    }

    #[test]
    fn with_no_daemon_the_published_providers_stand_for_what_it_will_connect_to() {
        let rig = Rig::new("idle", FakeDaemon::default());
        rig.publish("myna-whisper", "speech");
        rig.publish("myna-text", "text");
        let repository = NativeBackendRepository::new(rig.sources.clone());
        let snapshot = block_on(repository.discover(CancellationToken::new())).unwrap();
        assert_eq!(
            snapshot.active_state(),
            ActiveBackendState::Connected(identity("myna-whisper"))
        );
        let none = Rig::new("none", FakeDaemon::default());
        let snapshot = block_on(
            NativeBackendRepository::new(none.sources.clone()).discover(CancellationToken::new()),
        )
        .unwrap();
        assert_eq!(snapshot.active_state(), ActiveBackendState::Disconnected);
    }

    #[test]
    fn a_page_lists_the_servers_defaults_under_the_keys_the_file_holds() {
        let mut rig = Rig::new("defaults", running(&["myna-whisper"]));
        rig.sources.runner = Arc::new(FakeCommandRunner::scripted([
            Ok(CommandOutput::new(Some(0), "{ path=/p/python ; }", "")),
            Ok(CommandOutput::new(
                Some(0),
                r#"{"streaming": false, "sleep-idle-seconds": 300.0, "compute-type": "int8"}"#,
                "",
            )),
        ]));
        rig.sources
            .files
            .write(
                "myna-whisper",
                &[("sleep-idle-seconds".into(), ConfigValue::Integer(45))],
            )
            .unwrap();
        let repository = NativeBackendRepository::new(rig.sources.clone());
        let snapshot =
            block_on(repository.read_snapshot(&identity("myna-whisper"), CancellationToken::new()));
        assert_eq!(
            snapshot.value("sleep-idle-seconds"),
            Some(ConfigValue::Integer(45))
        );
        assert_eq!(
            snapshot.value("streaming"),
            Some(ConfigValue::Boolean(false))
        );
        assert_eq!(
            snapshot.value("compute-type"),
            Some(ConfigValue::Text("int8".into()))
        );
    }

    #[test]
    fn a_snapshot_reads_the_backend_file_the_engines_and_whether_it_answered() {
        let mut daemon = running(&["myna-parakeet"]);
        daemon.0.insert(
            "ModelEngines",
            r#"[{"provider":"myna-parakeet","models":["tdt@cpu","tdt@gpu"]}]"#.to_owned(),
        );
        let rig = Rig::new("snapshot", daemon);
        rig.sources
            .files
            .write(
                "myna-parakeet",
                &[
                    ("model".into(), ConfigValue::Text("tdt".into())),
                    ("device".into(), ConfigValue::Text("gpu".into())),
                ],
            )
            .unwrap();
        let repository = NativeBackendRepository::new(rig.sources.clone());
        let snapshot = block_on(
            repository.read_snapshot(&identity("myna-parakeet"), CancellationToken::new()),
        );
        assert_eq!(
            snapshot.identity().config_handle(),
            Some(rig.sources.files.path("myna-parakeet").to_str().unwrap())
        );
        assert_eq!(snapshot.models().unwrap().active(), Some("tdt"));
        let engines = snapshot.engines().unwrap();
        assert_eq!(engines.active(), Some("gpu"));
        assert_eq!(engines.options().len(), 2);
        assert!(snapshot.status().unwrap().services()[0].is_active());
        assert!(snapshot.errors().is_empty());
        let silent =
            block_on(repository.read_snapshot(&identity("myna-whisper"), CancellationToken::new()));
        assert!(!silent.status().unwrap().services()[0].is_active());
        assert!(silent.models().is_none());
    }

    #[test]
    fn a_snapshot_says_where_the_backend_runs_and_why_not_on_the_npu() {
        let served = |said: &str| {
            let mut daemon = FakeDaemon::default();
            let speech = format!(r#"{{"provider":"myna-parakeet","answered":true{said}}}"#);
            daemon
                .0
                .insert("Features", format!(r#"{{"speech":[{speech}]}}"#));
            let rig = Rig::new("device", daemon);
            let repository = NativeBackendRepository::new(rig.sources.clone());
            block_on(repository.read_snapshot(&identity("myna-parakeet"), CancellationToken::new()))
        };
        let npu = served(r#","device":"npu""#);
        assert_eq!(npu.device(), Some("npu"));
        assert!(npu.status().unwrap().notices().is_empty());
        let cpu = served(r#","device":"cpu","npu_refused":"it is off""#);
        assert_eq!(cpu.device(), Some("cpu"));
        assert_eq!(
            cpu.status().unwrap().notices(),
            ["Not using the NPU: it is off"]
        );
        assert_eq!(served("").device(), None);
    }

    #[test]
    fn the_observer_names_the_daemons_providers_and_their_builds() {
        let rig = Rig::new("observer", running(&["myna-whisper"]));
        let observer = NativeObserver::new(rig.sources.clone());
        let builds = block_on(observer.installed_components(CancellationToken::new())).unwrap();
        assert_eq!(builds[0].name, CLIENT_COMPONENT);
        assert_eq!(builds[1].name, "myna-whisper");
        assert_eq!(builds[1].version, "0.4.0");
        assert!(builds.iter().all(|b| b.packaging == RuntimeKind::Native));
        let standing = observer.provider_standing_blocking().unwrap();
        assert!(standing.feeds_myna("myna-whisper"));
        assert_eq!(standing.speech_models(), ["myna-whisper"]);
        assert!(
            block_on(observer.network_providers(CancellationToken::new()))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn processes_are_found_by_program_and_by_provider_id() {
        let proc = std::env::temp_dir().join(format!("myna-native-proc-{}", std::process::id()));
        for (pid, cmdline, kb) in [
            (100, "/usr/bin/myna-hud\0", 51_000),
            (101, "/usr/bin/myna-desktop\0", 19_000),
            (
                102,
                "/usr/lib/myna/whisper/bin/python\0-m\0myna.server\0--provider-id\0myna-whisper\0--idle-action\0exit\0",
                80_000,
            ),
        ] {
            let dir = proc.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cmdline"), cmdline).unwrap();
            std::fs::write(
                dir.join("status"),
                format!("VmHWM:\t{kb} kB\nVmRSS:\t{} kB\n", kb / 2),
            )
            .unwrap();
        }
        let daemon = daemon_process_in(&proc).map(|p| p.pid);
        let provider = provider_process_in(&proc, "myna-whisper").map(|p| p.pid);
        let other = provider_process_in(&proc, "myna-parakeet");
        std::fs::remove_dir_all(&proc).unwrap();
        assert_eq!((daemon, provider, other), (Some(101), Some(102), None));
    }
}
