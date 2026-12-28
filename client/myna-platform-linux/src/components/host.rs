//! The machine as the desktops' component statuses read it, and the
//! components the desktops without a shell extension share: the input method
//! Myna types through (`IBus` set up each desktop's way, or the fcitx5 the user
//! runs), and the autostart entry that hosts the dictation indicator.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use gio::glib;
use myna_platform::components::{
    Blocker, Component, ComponentError, ComponentStatus, Components, Purpose, StepKind,
};

use crate::command::{CancellationToken, CommandError, CommandRequest, CommandRunner};

/// `IBus` as the active input method.
pub const IBUS: &str = "ibus";

/// fcitx5 as the input method, where the desktop itself sets `IBus` up: its
/// process's name too.
pub const FCITX5: &str = "fcitx5";
/// Myna's fcitx5 addon (`client/fcitx5-addon`), as a process that loaded it
/// maps it. The myna-config deb ships it.
const FCITX5_ADDON: &str = "/fcitx5/libmyna.so";

/// The XDG autostart entry that starts the HUD host with the session. The
/// myna-config deb ships it in `/etc/xdg/autostart` (`data/` here).
pub const HUD_HOST_AUTOSTART: &str = "com.canonical.Myna.HudHost.desktop";
/// The supervisor the entry starts (`hud_host`).
const HUD_HOST_PROCESS: &str = "myna-hud-host";
const SYSTEMD_RUN: &str = "systemd-run";

/// How a desktop makes `IBus` the input method.
#[async_trait(?Send)]
pub trait IbusSetup: Default {
    /// The step that sets it up, as a failure names it.
    const STEP: &'static str;
    /// Where the user switches away from another input method.
    const SETTINGS: &'static str;

    fn status(&self, host: &Host) -> ComponentStatus;

    async fn set_up(&self, runner: &dyn CommandRunner) -> Result<(), ComponentError>;
}

/// `IBus` set up `S`'s way, and the HUD host's autostart entry.
pub struct HostComponents<S> {
    host: Host,
    runner: Arc<dyn CommandRunner>,
    ibus: S,
}

impl<S> std::fmt::Debug for HostComponents<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostComponents").finish_non_exhaustive()
    }
}

impl<S: IbusSetup> HostComponents<S> {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self::with_host(Host::current(), runner)
    }

    pub fn with_host(host: Host, runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            host,
            runner,
            ibus: S::default(),
        }
    }
}

#[async_trait(?Send)]
impl<S: IbusSetup> Components for HostComponents<S> {
    fn required(&self) -> Vec<Component> {
        vec![
            Component {
                id: IBUS.to_owned(),
                purpose: Purpose::TextInput,
            },
            Component {
                id: HUD_HOST_AUTOSTART.to_owned(),
                purpose: Purpose::StatusSurface,
            },
        ]
    }

    async fn status(&self, id: &str) -> ComponentStatus {
        match id {
            IBUS => self.input_method().0,
            HUD_HOST_AUTOSTART => self.host.hud_host_status(),
            _ => ComponentStatus::Unavailable,
        }
    }

    async fn enable(&self, id: &str) -> Result<(), ComponentError> {
        match id {
            IBUS => {}
            HUD_HOST_AUTOSTART => return self.start_hud_host().await,
            _ => return Err(ComponentError::Unknown(id.to_owned())),
        }
        let failed = |message: &str| Err(command_failed(S::STEP, message));
        let (status, framework) = self.input_method();
        if framework == Framework::Fcitx5 {
            return restart_fcitx5(status, self.runner.as_ref()).await;
        }
        match status {
            ComponentStatus::Active | ComponentStatus::ActiveAfterRelogin => Ok(()),
            ComponentStatus::Inactive | ComponentStatus::NeedsRelogin => {
                self.ibus.set_up(self.runner.as_ref()).await
            }
            ComponentStatus::Unavailable => failed("IBus is not installed"),
            ComponentStatus::Blocked(_) => failed(&format!(
                "another input method is chosen; switch it in {}",
                S::SETTINGS
            )),
            ComponentStatus::Failed => failed("IBus is not running"),
        }
    }
}

/// What text goes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Framework {
    Ibus,
    Fcitx5,
}

impl<S: IbusSetup> HostComponents<S> {
    /// `IBus` where it works, else the fcitx5 that runs: the user's choice,
    /// which is never switched.
    fn input_method(&self) -> (ComponentStatus, Framework) {
        let ibus = self.ibus.status(&self.host);
        match self.host.fcitx5_status() {
            Some(fcitx5) if ibus != ComponentStatus::Active => (fcitx5, Framework::Fcitx5),
            _ => (ibus, Framework::Ibus),
        }
    }
}

/// Have fcitx5 load the addon a package installed since it started.
pub async fn restart_fcitx5(
    status: ComponentStatus,
    runner: &dyn CommandRunner,
) -> Result<(), ComponentError> {
    const STEP: &str = "gdbus call org.fcitx.Fcitx.Controller1.Restart";
    if matches!(
        status,
        ComponentStatus::Active | ComponentStatus::ActiveAfterRelogin
    ) {
        return Ok(());
    }
    let arguments = [
        "call",
        "--session",
        "--dest=org.fcitx.Fcitx5",
        "--object-path=/controller",
        "--method=org.fcitx.Fcitx.Controller1.Restart",
    ];
    let request = CommandRequest::new("gdbus".to_owned(), arguments.map(str::to_owned).to_vec());
    match runner.run(request, CancellationToken::new()).await {
        Ok(_) => Ok(()),
        Err(CommandError::Cancelled) => Err(ComponentError::Cancelled),
        Err(error) => Err(command_failed(STEP, &error.to_string())),
    }
}

impl<S> HostComponents<S> {
    /// Start the host an entry installed since login names, which the
    /// session would only start at the next one. It runs as a transient user
    /// unit, in the session's environment as the user manager holds it, the
    /// way Plasma runs autostart entries, rather than in Myna Settings' own.
    async fn start_hud_host(&self) -> Result<(), ComponentError> {
        let setting = |message: &str| {
            Err(ComponentError::Failed {
                kind: StepKind::Setting,
                step: HUD_HOST_AUTOSTART.to_owned(),
                message: message.to_owned(),
            })
        };
        match self.host.hud_host_status() {
            ComponentStatus::Active | ComponentStatus::ActiveAfterRelogin => return Ok(()),
            // Myna Settings cannot install the entry; only the package does.
            ComponentStatus::Unavailable => return setting("the myna-config package installs it"),
            ComponentStatus::Blocked(_) => {
                return setting("it is turned off in the session's autostart settings");
            }
            ComponentStatus::Inactive | ComponentStatus::NeedsRelogin | ComponentStatus::Failed => {
            }
        }
        let Some(exec) = self.host.hud_host_entry().and_then(|entry| {
            let file = glib::KeyFile::new();
            file.load_from_file(entry, glib::KeyFileFlags::NONE).ok()?;
            let exec = file.string("Desktop Entry", "Exec").ok()?;
            glib::shell_parse_argv(exec.as_str()).ok()
        }) else {
            return setting("its Exec line cannot be read");
        };
        let mut arguments = [
            "--user",
            "--collect",
            "--quiet",
            &format!("--unit={HUD_HOST_PROCESS}"),
            "--",
        ]
        .map(str::to_owned)
        .to_vec();
        arguments.extend(exec.iter().map(|word| word.to_string_lossy().into_owned()));
        let request = CommandRequest::new(SYSTEMD_RUN.to_owned(), arguments);
        match self.runner.run(request, CancellationToken::new()).await {
            Ok(_) => Ok(()),
            Err(CommandError::Cancelled) => Err(ComponentError::Cancelled),
            Err(error) => Err(command_failed(SYSTEMD_RUN, &error.to_string())),
        }
    }
}

/// Whether this process runs in a Flatpak sandbox, which cannot see the
/// host's programs or processes.
pub fn sandboxed() -> bool {
    Path::new("/.flatpak-info").exists()
}

/// What a sandbox can tell of the `IBus` the host runs: the bus answers.
pub fn sandboxed_ibus_status() -> ComponentStatus {
    if crate::inject::ibus::bus_answers() {
        ComponentStatus::Active
    } else {
        ComponentStatus::Unavailable
    }
}

#[derive(Clone, Debug)]
pub struct Host {
    /// The session's environment: `GTK_IM_MODULE`, `XMODIFIERS`.
    pub env: HashMap<String, String>,
    /// Where programs are looked up.
    pub path: Vec<PathBuf>,
    /// `/proc`.
    pub proc_dir: PathBuf,
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME`.
    pub config_home: PathBuf,
    /// `$XDG_CONFIG_DIRS`, most preferred first.
    pub config_dirs: Vec<PathBuf>,
}

impl Host {
    /// This process's session.
    pub fn current() -> Self {
        let env = ["GTK_IM_MODULE", "XMODIFIERS"]
            .into_iter()
            .filter_map(|name| Some((name.to_owned(), std::env::var(name).ok()?)))
            .collect();
        Self {
            env,
            path: std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
            proc_dir: PathBuf::from("/proc"),
            home: glib::home_dir(),
            config_home: glib::user_config_dir(),
            config_dirs: glib::system_config_dirs(),
        }
    }

    pub fn ibus_installed(&self) -> bool {
        self.path
            .iter()
            .any(|dir| dir.join("ibus-daemon").is_file())
    }

    /// Whether Myna types through the fcitx5 this user runs, `None` without
    /// one. Not loaded yet, its next start loads the addon: a restart, or the
    /// next login where the compositor started it on a socket of its own
    /// (Plasma), since fcitx5 then ignores being asked to restart.
    pub fn fcitx5_status(&self) -> Option<ComponentStatus> {
        let mut running = self.processes(FCITX5).peekable();
        running.peek()?;
        let mut status = ComponentStatus::Inactive;
        for process in running {
            if std::fs::read_to_string(process.join("maps"))
                .is_ok_and(|maps| maps.contains(FCITX5_ADDON))
            {
                return Some(ComponentStatus::Active);
            }
            if std::fs::read(process.join("environ")).is_ok_and(|environ| {
                environ
                    .split(|byte| *byte == 0)
                    .any(|entry| entry.starts_with(b"WAYLAND_SOCKET="))
            }) {
                status = ComponentStatus::ActiveAfterRelogin;
            }
        }
        Some(status)
    }

    /// The entry the package installed, from the most preferred directory.
    fn hud_host_entry(&self) -> Option<PathBuf> {
        self.config_dirs
            .iter()
            .map(|dir| dir.join("autostart").join(HUD_HOST_AUTOSTART))
            .find(|path| path.is_file())
    }

    pub fn hud_host_status(&self) -> ComponentStatus {
        let Some(entry) = self.hud_host_entry() else {
            return ComponentStatus::Unavailable;
        };
        // Xfce's session settings and Plasma's autostart page write a user
        // copy with Hidden=true to turn an entry off.
        let user = self.config_home.join("autostart").join(HUD_HOST_AUTOSTART);
        if (user.is_file() && key_file_says(&user, "Hidden", true))
            || key_file_says(&entry, "Hidden", true)
        {
            return ComponentStatus::Blocked(Blocker::TurnedOff);
        }
        // The entry starts the supervisor with the session, so one installed
        // mid-session has not run yet.
        if self.running(HUD_HOST_PROCESS) {
            ComponentStatus::Active
        } else {
            ComponentStatus::NeedsRelogin
        }
    }

    /// A process of this user whose `comm` is `name`.
    pub fn running(&self, name: &str) -> bool {
        self.processes(name).next().is_some()
    }

    /// The `/proc` directories of this user's processes whose `comm` is
    /// `name`.
    fn processes<'a>(&self, name: &'a str) -> impl Iterator<Item = PathBuf> + use<'a> {
        use std::os::unix::fs::MetadataExt;
        #[expect(
            unsafe_code,
            reason = "query current uid via getuid(2) to filter /proc entries"
        )]
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        std::fs::read_dir(&self.proc_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(move |entry| {
                std::fs::read_to_string(entry.path().join("comm"))
                    .is_ok_and(|comm| comm.trim() == name)
                    && entry.metadata().is_ok_and(|meta| meta.uid() == uid)
            })
            .map(|entry| entry.path())
    }
}

/// Whether `[Desktop Entry]` sets `key` to `value`.
fn key_file_says(path: &Path, key: &str, value: bool) -> bool {
    let file = glib::KeyFile::new();
    file.load_from_file(path, glib::KeyFileFlags::NONE).is_ok()
        && file
            .boolean("Desktop Entry", key)
            .is_ok_and(|set| set == value)
}

/// A command step that failed, or could not be run.
pub fn command_failed(step: &str, message: &str) -> ComponentError {
    ComponentError::Failed {
        kind: StepKind::Command,
        step: step.to_owned(),
        message: message.to_owned(),
    }
}
