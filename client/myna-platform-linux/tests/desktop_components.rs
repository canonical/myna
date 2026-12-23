//! The Xfce and KDE components against a scratch home, `/proc`, `PATH` and
//! config directories, and a scripted `im-config` and `ibus`.

#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use myna_platform::components::{
    Blocker, ComponentError, ComponentStatus, Components, Purpose, StepKind,
};
use myna_platform_linux::command::{CommandError, CommandOutput, FakeCommandRunner};
use myna_platform_linux::components::gnome::GnomeComponents;
use myna_platform_linux::components::host::{FCITX5, HUD_HOST_AUTOSTART, Host, IBUS};
use myna_platform_linux::components::kde::KdeComponents;
use myna_platform_linux::components::xfce::XfceComponents;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("myna-xfce-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

struct Session {
    scratch: Scratch,
    env: HashMap<String, String>,
}

impl Session {
    /// `IBus` installed, the session set up for it, its daemon running.
    fn ibus(tag: &str) -> Self {
        let session = Self {
            scratch: Scratch::new(tag),
            env: HashMap::from([
                ("GTK_IM_MODULE".to_owned(), "ibus".to_owned()),
                ("XMODIFIERS".to_owned(), "@im=ibus".to_owned()),
            ]),
        };
        session.install_ibus();
        session.run("ibus-daemon");
        session
    }

    fn install_ibus(&self) {
        std::fs::write(self.scratch.path("bin").join("ibus-daemon"), "").unwrap();
    }

    fn run(&self, comm: &str) {
        let process = self.scratch.path("proc").join(comm);
        std::fs::create_dir_all(&process).unwrap();
        std::fs::write(process.join("comm"), format!("{comm}\n")).unwrap();
    }

    /// fcitx5 running, with Myna's addon loaded or not.
    fn run_fcitx5(&self, addon: bool) {
        self.run("fcitx5");
        let maps = if addon {
            "7f00-7f01 r-xp 00000000 fd:01 1 /usr/lib/x86_64-linux-gnu/fcitx5/libmyna.so\n"
        } else {
            "7f00-7f01 r-xp 00000000 fd:01 1 /usr/lib/x86_64-linux-gnu/fcitx5/libpinyin.so\n"
        };
        std::fs::write(self.scratch.path("proc/fcitx5").join("maps"), maps).unwrap();
    }

    fn without_session_env(mut self) -> Self {
        self.env.clear();
        self
    }

    fn xinputrc(&self, body: &str) {
        std::fs::write(self.scratch.path("home").join(".xinputrc"), body).unwrap();
    }

    fn autostart(&self, name: &str, body: &str) -> PathBuf {
        let dir = self.scratch.path(&format!("{name}/autostart"));
        let file = dir.join(HUD_HOST_AUTOSTART);
        std::fs::write(&file, body).unwrap();
        file
    }

    fn host(&self) -> Host {
        Host {
            env: self.env.clone(),
            path: vec![self.scratch.path("bin")],
            proc_dir: self.scratch.path("proc"),
            home: self.scratch.path("home"),
            config_home: self.scratch.path("user"),
            config_dirs: vec![self.scratch.path("system")],
        }
    }

    fn components(&self, runner: &FakeCommandRunner) -> XfceComponents {
        XfceComponents::with_host(self.host(), Arc::new(runner.clone()))
    }

    fn kde(&self, runner: &FakeCommandRunner) -> KdeComponents {
        KdeComponents::with_host(self.host(), Arc::new(runner.clone()))
    }

    /// The desktops that host the indicator through the autostart entry.
    fn both(&self) -> [Box<dyn Components>; 2] {
        let runner = FakeCommandRunner::default();
        [
            Box::new(self.components(&runner)),
            Box::new(self.kde(&runner)),
        ]
    }

    /// The HUD host's status, which both desktops read alike.
    fn hud_host(&self) -> ComponentStatus {
        let [xfce, kde] = self.both().map(|c| block_on(c.status(HUD_HOST_AUTOSTART)));
        assert_eq!(xfce, kde);
        xfce
    }

    /// A kwinrc in `dir`, `user` or `system`.
    fn kwinrc(&self, dir: &str, body: &str) {
        std::fs::write(self.scratch.path(dir).join("kwinrc"), body).unwrap();
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    gio::glib::MainContext::new().block_on(future)
}

fn status(session: &Session, id: &str) -> ComponentStatus {
    block_on(session.components(&FakeCommandRunner::default()).status(id))
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "test helper builds Result values for FakeCommandRunner scripts"
)]
fn ok() -> Result<CommandOutput, CommandError> {
    Ok(CommandOutput::new(Some(0), "", ""))
}

fn refused(stderr: &str) -> Result<CommandOutput, CommandError> {
    Err(CommandError::NonZero {
        exit_status: Some(2),
        stdout: String::new(),
        stderr: stderr.to_owned(),
    })
}

fn args(runner: &FakeCommandRunner) -> Vec<Vec<String>> {
    runner
        .calls()
        .iter()
        .map(|call| {
            let mut words = vec![call.executable().to_owned()];
            words.extend(call.arguments().iter().cloned());
            words
        })
        .collect()
}

#[test]
fn xfce_and_plasma_need_ibus_and_a_host_for_the_indicator() {
    let session = Session::ibus("required");
    for components in session.both() {
        let seen: Vec<(String, Purpose)> = components
            .required()
            .into_iter()
            .map(|component| (component.id, component.purpose))
            .collect();
        assert_eq!(
            seen,
            [
                (IBUS.to_owned(), Purpose::TextInput),
                (HUD_HOST_AUTOSTART.to_owned(), Purpose::StatusSurface)
            ]
        );
    }
}

#[test]
fn ibus_in_the_session_with_its_daemon_is_active() {
    assert_eq!(
        status(&Session::ibus("active"), IBUS),
        ComponentStatus::Active
    );
}

#[test]
fn a_session_set_up_for_ibus_whose_daemon_is_gone_has_failed() {
    let session = Session::ibus("gone");
    std::fs::remove_dir_all(session.scratch.path("proc").join("ibus-daemon")).unwrap();
    session.run("pipewire");
    assert_eq!(status(&session, IBUS), ComponentStatus::Failed);
}

#[test]
fn xubuntu_without_ibus_is_unavailable_and_nothing_is_installed() {
    let session = Session::ibus("absent");
    std::fs::remove_file(session.scratch.path("bin").join("ibus-daemon")).unwrap();
    assert_eq!(status(&session, IBUS), ComponentStatus::Unavailable);
    let runner = FakeCommandRunner::default();
    let error = block_on(session.components(&runner).enable(IBUS)).unwrap_err();
    assert!(matches!(error, ComponentError::Failed { .. }), "{error:?}");
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
}

#[test]
fn ibus_installed_since_login_waits_for_a_relogin_once_chosen() {
    let session = Session::ibus("since-login").without_session_env();
    assert_eq!(status(&session, IBUS), ComponentStatus::NeedsRelogin);

    let runner = FakeCommandRunner::scripted([ok()]);
    block_on(session.components(&runner).enable(IBUS)).unwrap();
    assert_eq!(args(&runner), [["im-config", "-n", "ibus"]]);

    session.xinputrc("# im-config(8) generated\nrun_im ibus\n# signature\n");
    assert_eq!(status(&session, IBUS), ComponentStatus::ActiveAfterRelogin);
    // Nothing more to do.
    let runner = FakeCommandRunner::default();
    block_on(session.components(&runner).enable(IBUS)).unwrap();
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
}

#[test]
fn the_im_config_that_dropped_dash_n_is_asked_with_dash_w() {
    let session = Session::ibus("dash-w").without_session_env();
    let runner = FakeCommandRunner::scripted([refused("unknown option -n"), ok()]);
    block_on(session.components(&runner).enable(IBUS)).unwrap();
    assert_eq!(
        args(&runner),
        [["im-config", "-n", "ibus"], ["im-config", "-w", "ibus"]]
    );
}

#[test]
fn an_im_config_that_fails_is_reported_as_the_command() {
    let session = Session::ibus("fails").without_session_env();
    let runner = FakeCommandRunner::scripted([refused("first"), refused("second")]);
    let error = block_on(session.components(&runner).enable(IBUS)).unwrap_err();
    match error {
        ComponentError::Failed {
            kind: StepKind::Command,
            step,
            message,
        } => {
            assert_eq!(step, "im-config -w ibus");
            assert!(message.contains("second"), "{message}");
        }
        other @ (ComponentError::Unknown(_)
        | ComponentError::Cancelled
        | ComponentError::Failed { .. }) => panic!("{other:?}"),
    }
    let runner = FakeCommandRunner::scripted([Err(CommandError::NotFound {
        executable: "im-config".into(),
    })]);
    let error = block_on(session.components(&runner).enable(IBUS)).unwrap_err();
    assert!(
        matches!(&error, ComponentError::Failed { message, .. } if message.contains("not installed")),
        "{error:?}"
    );
    assert_eq!(runner.calls().len(), 1);
}

#[test]
fn another_input_method_is_left_alone() {
    let session = Session::ibus("fcitx").without_session_env();
    session.xinputrc("run_im fcitx5\n");
    assert_eq!(
        status(&session, IBUS),
        ComponentStatus::Blocked(Blocker::Incompatible)
    );
    let mut session = Session::ibus("fcitx-env").without_session_env();
    session.env.insert("GTK_IM_MODULE".into(), "fcitx".into());
    assert_eq!(
        status(&session, IBUS),
        ComponentStatus::Blocked(Blocker::Incompatible)
    );
    let runner = FakeCommandRunner::default();
    assert!(block_on(session.components(&runner).enable(IBUS)).is_err());
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
}

#[test]
fn a_commented_xinputrc_line_chooses_nothing() {
    let session = Session::ibus("commented").without_session_env();
    session.xinputrc("# run_im fcitx5\n");
    assert_eq!(status(&session, IBUS), ComponentStatus::NeedsRelogin);
}

#[test]
fn the_indicator_host_is_the_autostart_entry_the_package_ships() {
    let session = Session::ibus("hud");
    assert_eq!(session.hud_host(), ComponentStatus::Unavailable);
    let entry = session.autostart(
        "system",
        "[Desktop Entry]\nType=Application\nExec=myna-hud-host\nOnlyShowIn=XFCE;\n",
    );
    // Installed, but this session started before it was.
    assert_eq!(session.hud_host(), ComponentStatus::NeedsRelogin);
    session.run("myna-hud-host");
    assert_eq!(session.hud_host(), ComponentStatus::Active);

    // Xfce's session settings and Plasma's turn an entry off with a user copy.
    session.autostart("user", "[Desktop Entry]\nHidden=true\n");
    assert_eq!(
        session.hud_host(),
        ComponentStatus::Blocked(Blocker::TurnedOff)
    );
    std::fs::remove_file(
        session
            .scratch
            .path("user/autostart")
            .join(HUD_HOST_AUTOSTART),
    )
    .unwrap();
    assert_eq!(session.hud_host(), ComponentStatus::Active);

    std::fs::write(&entry, "[Desktop Entry]\nExec=x\nHidden=true\n").unwrap();
    assert_eq!(
        session.hud_host(),
        ComponentStatus::Blocked(Blocker::TurnedOff)
    );
}

#[test]
fn the_package_not_myna_settings_installs_the_host() {
    let session = Session::ibus("hud-enable");
    for components in session.both() {
        let error = block_on(components.enable(HUD_HOST_AUTOSTART)).unwrap_err();
        assert!(
            matches!(
                error,
                ComponentError::Failed {
                    kind: StepKind::Setting,
                    ..
                }
            ),
            "{error:?}"
        );
    }
}

/// The deb installed mid-session (issue #79): the entry starts the host only
/// at the next login, so enabling starts it now, in the session's
/// environment as the user manager holds it, the way Plasma runs autostart.
#[test]
fn an_entry_installed_since_login_starts_its_host_at_once() {
    let session = Session::ibus("hud-start");
    session.autostart(
        "system",
        "[Desktop Entry]\nType=Application\nExec=/usr/libexec/myna-config/myna-hud-host\n",
    );
    assert_eq!(session.hud_host(), ComponentStatus::NeedsRelogin);
    for desktop in ["xfce", "kde"] {
        let runner = FakeCommandRunner::scripted([ok()]);
        let enabled = match desktop {
            "xfce" => block_on(session.components(&runner).enable(HUD_HOST_AUTOSTART)),
            _ => block_on(session.kde(&runner).enable(HUD_HOST_AUTOSTART)),
        };
        assert_eq!(enabled, Ok(()), "{desktop}");
        assert_eq!(
            args(&runner),
            [[
                "systemd-run",
                "--user",
                "--collect",
                "--quiet",
                "--unit=myna-hud-host",
                "--",
                "/usr/libexec/myna-config/myna-hud-host"
            ]],
            "{desktop}"
        );
    }

    let runner = FakeCommandRunner::scripted([refused("Failed to start transient service unit")]);
    let error = block_on(session.kde(&runner).enable(HUD_HOST_AUTOSTART)).unwrap_err();
    assert!(
        matches!(
            &error,
            ComponentError::Failed { kind: StepKind::Command, step, message }
                if step == "systemd-run" && message.contains("Failed to start transient service unit")
        ),
        "{error:?}"
    );
}

#[test]
fn a_running_or_turned_off_host_is_not_started() {
    let session = Session::ibus("hud-no-start");
    session.autostart(
        "system",
        "[Desktop Entry]\nType=Application\nExec=/usr/libexec/myna-config/myna-hud-host\n",
    );
    session.run("myna-hud-host");
    let runner = FakeCommandRunner::default();
    assert_eq!(
        block_on(session.kde(&runner).enable(HUD_HOST_AUTOSTART)),
        Ok(())
    );
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );

    std::fs::remove_dir_all(session.scratch.path("proc").join("myna-hud-host")).unwrap();
    session.autostart("user", "[Desktop Entry]\nHidden=true\n");
    let error = block_on(session.kde(&runner).enable(HUD_HOST_AUTOSTART)).unwrap_err();
    assert!(
        matches!(
            error,
            ComponentError::Failed {
                kind: StepKind::Setting,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
}

#[test]
fn a_component_of_another_desktop_is_unknown() {
    let session = Session::ibus("unknown");
    let components = session.components(&FakeCommandRunner::default());
    assert_eq!(
        block_on(components.status("myna-shell@canonical.com")),
        ComponentStatus::Unavailable
    );
    assert_eq!(
        block_on(components.enable("myna-shell@canonical.com")),
        Err(ComponentError::Unknown("myna-shell@canonical.com".into()))
    );
}

#[test]
fn the_shipped_entry_is_the_one_the_status_looks_for() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("myna-config")
        .join("data")
        .join(HUD_HOST_AUTOSTART);
    let entry = gio::glib::KeyFile::new();
    entry
        .load_from_file(&path, gio::glib::KeyFileFlags::NONE)
        .expect("the package ships the entry");
    let get = |key: &str| entry.string("Desktop Entry", key).unwrap().to_string();
    assert_eq!(get("OnlyShowIn"), "XFCE;KDE;");
    assert_eq!(get("NoDisplay"), "true");
    assert_eq!(get("Exec"), "/usr/libexec/myna-config/myna-hud-host");
    assert!(entry.boolean("Desktop Entry", "Hidden").is_err());
}

/// What `ibus start --type kde-wayland` writes.
const KWIN_RUNS_IBUS: &str = "[Wayland]\nInputMethod[$e]=/usr/share/applications/org.freedesktop.IBus.Panel.Wayland.Gtk3.desktop\n";

fn kde_status(session: &Session) -> ComponentStatus {
    block_on(session.kde(&FakeCommandRunner::default()).status(IBUS))
}

#[test]
fn ibus_run_by_kwin_is_active() {
    let session = Session::ibus("kde-active").without_session_env();
    session.kwinrc("user", &format!("[Plugins]\nfoo=true\n\n{KWIN_RUNS_IBUS}"));
    assert_eq!(kde_status(&session), ComponentStatus::Active);
    let runner = FakeCommandRunner::default();
    block_on(session.kde(&runner).enable(IBUS)).unwrap();
    assert!(
        runner.calls().is_empty(),
        "ibus start hangs when nothing changes"
    );

    std::fs::remove_dir_all(session.scratch.path("proc").join("ibus-daemon")).unwrap();
    assert_eq!(kde_status(&session), ComponentStatus::Failed);
    assert!(block_on(session.kde(&runner).enable(IBUS)).is_err());
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
}

#[test]
fn a_fresh_plasma_starts_ibus_through_kwin_at_once() {
    let session = Session::ibus("kde-fresh").without_session_env();
    session.kwinrc(
        "user",
        "[Wayland]\nVirtualKeyboardEnabled=false\n[Xwayland]\nInputMethod=x\n",
    );
    assert_eq!(kde_status(&session), ComponentStatus::Inactive);
    let runner = FakeCommandRunner::scripted([ok()]);
    block_on(session.kde(&runner).enable(IBUS)).unwrap();
    assert_eq!(args(&runner), [["ibus", "start", "--type", "kde-wayland"]]);
    assert!(runner.calls()[0].timeout().is_some());
}

fn session_bus_race() -> Result<CommandOutput, CommandError> {
    Err(CommandError::NonZero {
        exit_status: Some(1),
        stdout: String::new(),
        stderr: "GLib-GIO-CRITICAL **: g_dbus_connection_is_closed: assertion 'G_IS_DBUS_CONNECTION (connection)' failed".to_owned(),
    })
}

#[test]
fn an_ibus_start_that_loses_the_session_bus_race_is_tried_again() {
    let session = Session::ibus("kde-race").without_session_env();
    let runner = FakeCommandRunner::scripted([session_bus_race(), ok()]);
    block_on(session.kde(&runner).enable(IBUS)).unwrap();
    assert_eq!(
        args(&runner),
        [["ibus", "start", "--type", "kde-wayland"]; 2]
    );
}

#[test]
fn an_ibus_start_that_keeps_losing_the_race_gives_up_after_three_tries() {
    let session = Session::ibus("kde-race-forever").without_session_env();
    let runner = FakeCommandRunner::scripted([
        session_bus_race(),
        session_bus_race(),
        session_bus_race(),
        ok(),
    ]);
    assert!(block_on(session.kde(&runner).enable(IBUS)).is_err());
    assert_eq!(runner.calls().len(), 3);
}

#[test]
fn an_ibus_start_failing_for_another_reason_is_not_tried_again() {
    let session = Session::ibus("kde-no-retry").without_session_env();
    let runner = FakeCommandRunner::scripted([refused("not KDE"), ok()]);
    assert!(block_on(session.kde(&runner).enable(IBUS)).is_err());
    assert_eq!(runner.calls().len(), 1);
}

#[test]
fn an_ibus_start_that_fails_is_reported_as_the_command() {
    let session = Session::ibus("kde-fails").without_session_env();
    let runner = FakeCommandRunner::scripted([refused("not KDE")]);
    match block_on(session.kde(&runner).enable(IBUS)).unwrap_err() {
        ComponentError::Failed {
            kind: StepKind::Command,
            step,
            message,
        } => {
            assert_eq!(step, "ibus start --type kde-wayland");
            assert!(message.contains("not KDE"), "{message}");
        }
        other @ (ComponentError::Unknown(_)
        | ComponentError::Cancelled
        | ComponentError::Failed { .. }) => panic!("{other:?}"),
    }
    let runner = FakeCommandRunner::scripted([Err(CommandError::Cancelled)]);
    assert_eq!(
        block_on(session.kde(&runner).enable(IBUS)),
        Err(ComponentError::Cancelled)
    );
}

#[test]
fn the_users_kwinrc_overrides_the_systems() {
    let session = Session::ibus("kde-cascade").without_session_env();
    session.kwinrc("system", KWIN_RUNS_IBUS);
    assert_eq!(kde_status(&session), ComponentStatus::Active);
    session.kwinrc("user", "[Wayland]\nInputMethod=\n");
    assert_eq!(kde_status(&session), ComponentStatus::Inactive);
}

#[test]
fn fcitx5_chosen_on_plasma_but_not_running_is_left_alone() {
    let session = Session::ibus("kde-fcitx").without_session_env();
    session.kwinrc(
        "user",
        "[Wayland]\nInputMethod[$e]=/usr/share/applications/org.fcitx.Fcitx5.desktop\n",
    );
    assert_eq!(
        kde_status(&session),
        ComponentStatus::Blocked(Blocker::Incompatible)
    );
    let runner = FakeCommandRunner::default();
    assert!(block_on(session.kde(&runner).enable(IBUS)).is_err());
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
}

/// fcitx5 with the addon is an input method Myna types through, whatever the
/// desktop was told to run; nothing is switched to `IBus`.
#[test]
fn a_running_fcitx5_with_the_addon_is_the_input_method() {
    let session = Session::ibus("fcitx-loaded").without_session_env();
    session.kwinrc(
        "user",
        "[Wayland]\nInputMethod=/usr/share/applications/org.fcitx.Fcitx5.desktop\n",
    );
    session.xinputrc("run_im fcitx5\n");
    session.run_fcitx5(true);
    for components in session.both() {
        assert_eq!(block_on(components.status(IBUS)), ComponentStatus::Active);
    }
    let runner = FakeCommandRunner::default();
    block_on(session.kde(&runner).enable(IBUS)).unwrap();
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
}

/// Installed since fcitx5 started: turning it on restarts fcitx5, once.
#[test]
fn an_fcitx5_without_the_addon_is_restarted_to_load_it() {
    let session = Session::ibus("fcitx-stale").without_session_env();
    session.xinputrc("run_im fcitx5\n");
    session.run_fcitx5(false);
    for components in session.both() {
        assert_eq!(block_on(components.status(IBUS)), ComponentStatus::Inactive);
    }
    let runner = FakeCommandRunner::scripted([ok()]);
    block_on(session.components(&runner).enable(IBUS)).unwrap();
    assert_eq!(
        args(&runner),
        [[
            "gdbus",
            "call",
            "--session",
            "--dest=org.fcitx.Fcitx5",
            "--object-path=/controller",
            "--method=org.fcitx.Fcitx.Controller1.Restart",
        ]]
    );
}

/// `KWin` starts fcitx5 on a socket of its own, and fcitx5 then ignores being
/// asked to restart: the next login loads the addon, and nothing is run.
#[test]
fn an_fcitx5_the_compositor_started_loads_the_addon_at_the_next_login() {
    let session = Session::ibus("fcitx-kwin").without_session_env();
    session.run_fcitx5(false);
    std::fs::write(
        session.scratch.path("proc/fcitx5").join("environ"),
        "HOME=/home/u\0WAYLAND_SOCKET=42\0",
    )
    .unwrap();
    assert_eq!(kde_status(&session), ComponentStatus::ActiveAfterRelogin);
    let runner = FakeCommandRunner::default();
    block_on(session.kde(&runner).enable(IBUS)).unwrap();
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
}

/// GNOME runs `IBus` itself, so it asks for an input method only where fcitx5
/// took its place.
#[test]
fn gnome_asks_for_fcitx5_only_where_it_runs() {
    let session = Session::ibus("gnome-fcitx");
    let runner = FakeCommandRunner::default();
    let input_methods = || -> Vec<String> {
        GnomeComponents::new()
            .with_host(session.host(), Arc::new(runner.clone()))
            .required()
            .into_iter()
            .filter(|component| component.purpose == Purpose::TextInput)
            .map(|component| component.id)
            .collect()
    };
    assert_eq!(input_methods(), <[String; 0]>::default());
    session.run_fcitx5(false);
    assert_eq!(input_methods(), [FCITX5]);
    let gnome = GnomeComponents::new().with_host(session.host(), Arc::new(runner.clone()));
    assert_eq!(block_on(gnome.status(FCITX5)), ComponentStatus::Inactive);
    session.run_fcitx5(true);
    assert_eq!(block_on(gnome.status(FCITX5)), ComponentStatus::Active);
}

/// `IBus` works, so an fcitx5 running beside it changes nothing.
#[test]
fn a_working_ibus_is_kept_beside_a_running_fcitx5() {
    let session = Session::ibus("fcitx-beside");
    session.kwinrc("user", KWIN_RUNS_IBUS);
    session.run_fcitx5(false);
    for components in session.both() {
        assert_eq!(block_on(components.status(IBUS)), ComponentStatus::Active);
    }
}

#[test]
fn plasma_without_ibus_is_unavailable_and_nothing_is_run() {
    let session = Session::ibus("kde-absent");
    std::fs::remove_file(session.scratch.path("bin").join("ibus-daemon")).unwrap();
    assert_eq!(kde_status(&session), ComponentStatus::Unavailable);
    let runner = FakeCommandRunner::default();
    assert!(block_on(session.kde(&runner).enable(IBUS)).is_err());
    assert_eq!(
        runner.calls(),
        <[myna_platform_linux::command::CommandRequest; 0]>::default()
    );
    assert_eq!(
        block_on(session.kde(&runner).enable("myna-shell@canonical.com")),
        Err(ComponentError::Unknown("myna-shell@canonical.com".into()))
    );
}
