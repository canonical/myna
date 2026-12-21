//! A fake snapd and desktop under the onboarding wizard, for the tests that
//! replay what snapd did during an install and read what the page shows.

#![expect(
    clippy::expect_used,
    clippy::print_stderr,
    clippy::unwrap_used,
    reason = "integration test helpers"
)]
#![allow(dead_code, reason = "each test binary uses part of the rig")]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use gtk4::prelude::*;
use gtk4::{self as gtk, glib};
use libadwaita as adw;
use myna_config::onboarding_ui::{OnboardingUi, Opener};
use myna_control::active_backend::SwitchPlan;
use myna_control::activity::Activity;
use myna_control::adapters::snap::changes::{parse_change, parse_changes};
use myna_control::backend_apply::ApplyPreview;
use myna_control::command::CancellationToken;
use myna_control::domain::{
    ActiveBackendState, BackendIdentity, BackendSnapshot, BackendSurfaceError, CommandResult,
    ConnectionSnapshot,
};
use myna_control::onboarding::{CLIENT_COMPONENT, Machine, assess};
use myna_control::ports::{BackendRepository, SystemConfiguratorError, SystemConfiguratorFailure};
use myna_control::runtime::ComponentBuild;
use myna_control::runtime::{PackageRuntime, SetUpPlan};
use myna_platform::components::{Component, ComponentError, ComponentStatus, Components};

pub(crate) const SNAP: u64 = 46_194_688;
pub(crate) const MODEL: u64 = 729_399_296;
pub(crate) const TICK: Duration = Duration::from_millis(20);

pub(crate) struct Repository;

#[async_trait(?Send)]
impl BackendRepository for Repository {
    async fn installed_components(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ComponentBuild>, BackendSurfaceError> {
        Ok(vec![ComponentBuild {
            name: CLIENT_COMPONENT.to_owned(),
            version: "1".to_owned(),
            ..ComponentBuild::default()
        }])
    }

    async fn discover(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, BackendSurfaceError> {
        Ok(ConnectionSnapshot::new(
            Vec::new(),
            ActiveBackendState::Disconnected,
        ))
    }

    async fn read_snapshot(
        &self,
        backend: &BackendIdentity,
        _cancellation: CancellationToken,
    ) -> BackendSnapshot {
        BackendSnapshot::empty(backend.clone())
    }

    async fn refresh(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, BackendSurfaceError> {
        self.discover(cancellation).await
    }
}

/// snapd, as its changes read while the privileged set-up runs: whatever
/// the test last put in `change`, until it ends the set-up.
#[derive(Clone, Default)]
pub(crate) struct Snapd {
    pub(crate) change: Rc<RefCell<Vec<Activity>>>,
    pub(crate) finished: Rc<Cell<bool>>,
    /// How the set-up ends once `finished`.
    pub(crate) outcome: Rc<RefCell<Option<SystemConfiguratorError>>>,
    /// snapd does not answer reads of its changes.
    pub(crate) away: Rc<Cell<bool>>,
    /// The set-ups started so far.
    pub(crate) set_ups: Rc<Cell<usize>>,
    /// The change a wizard following one started elsewhere finds finished.
    pub(crate) ended: Rc<RefCell<Option<Activity>>>,
    /// Every change snapd remembers, finished ones too, oldest first.
    pub(crate) history: Rc<RefCell<Vec<Activity>>>,
    /// How long snapd takes to answer a read of its changes.
    pub(crate) read_takes: Rc<Cell<Duration>>,
    /// The changes the user aborted, by id.
    pub(crate) aborted: Rc<RefCell<Vec<String>>>,
    /// How the next abort is refused, such as a dismissed polkit prompt.
    pub(crate) abort_refused: Rc<RefCell<Option<SystemConfiguratorError>>>,
}

/// What the snap runtime says of a failure, for a rig that stands in for it.
fn snap() -> myna_control::adapters::snap::system_configurator::SnapRuntime {
    myna_control::adapters::snap::system_configurator::SnapRuntime::new(std::sync::Arc::new(
        myna_control::command::FakeCommandRunner::default(),
    ))
}

impl Snapd {
    /// The running set-up ends, well or with `error`.
    pub(crate) fn end(&self, error: Option<SystemConfiguratorError>) {
        *self.outcome.borrow_mut() = error;
        self.finished.set(true);
    }
}

#[async_trait(?Send)]
impl PackageRuntime for Snapd {
    async fn prerequisites(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<myna_control::runtime::PrerequisiteState>, String> {
        Ok(vec![myna_control::runtime::PrerequisiteState {
            prerequisite: myna_control::runtime::Prerequisite::UserServices,
            met: true,
        }])
    }

    fn kind(&self) -> myna_control::runtime::RuntimeKind {
        myna_control::runtime::RuntimeKind::Snap
    }

    fn capabilities(&self) -> myna_control::runtime::RuntimeCapabilities {
        myna_control::runtime::RuntimeCapabilities::ALL
    }

    fn failure_evidence(
        &self,
        error: &SystemConfiguratorError,
        provider: &str,
        retrying: bool,
    ) -> Option<String> {
        snap().failure_evidence(error, provider, retrying)
    }

    fn install_failure_cause(&self, error: &SystemConfiguratorError) -> Option<String> {
        snap().install_failure_cause(error)
    }

    fn install_failure_note(&self, heading: &str, error: &SystemConfiguratorError) -> String {
        snap().install_failure_note(heading, error)
    }

    fn followed_failure_note(
        &self,
        heading: &str,
        failure: &myna_control::provider_install::ChangeFailure,
    ) -> String {
        snap().followed_failure_note(heading, failure)
    }

    fn activity_request(&self, id: &str) -> String {
        snap().activity_request(id)
    }

    fn failed_set_up_step(
        &self,
        step: Option<&myna_control::ports::FailedStep>,
    ) -> myna_control::onboarding::ComponentId {
        snap().failed_set_up_step(step)
    }

    async fn switch_connection(
        &self,
        _plan: &SwitchPlan,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        unreachable!("an install switches nothing")
    }

    async fn restart_daemon(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Ok(())
    }

    async fn configure_backend(
        &self,
        _preview: &ApplyPreview,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        unreachable!("an install applies nothing")
    }

    async fn activity_in_progress(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<Activity>, String> {
        if self.away.get() {
            return Err("cannot communicate with server: dial unix /run/snapd.socket: connect: no such file or directory".to_owned());
        }
        if !self.read_takes.get().is_zero() {
            glib::timeout_future(self.read_takes.get()).await;
        }
        Ok(self.change.borrow().clone())
    }

    async fn finished_activity(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<Activity>, String> {
        if self.away.get() {
            return Err("cannot communicate with server".to_owned());
        }
        Ok(self.history.borrow().clone())
    }

    async fn abort_activity(
        &self,
        change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        if let Some(refused) = self.abort_refused.borrow_mut().take() {
            return Err(refused);
        }
        self.aborted.borrow_mut().push(change_id.to_owned());
        Ok(())
    }

    async fn set_up(
        &self,
        _plan: &SetUpPlan,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        self.set_ups.set(self.set_ups.get() + 1);
        self.finished.set(false);
        while !self.finished.get() {
            glib::timeout_future(TICK).await;
        }
        self.outcome.borrow().clone().map_or(Ok(()), Err)
    }

    async fn install_provider(
        &self,
        _snap: &str,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        unreachable!("the set-up installs")
    }

    /// The change a wizard follows that was started elsewhere: the first
    /// one `change` holds.
    async fn activity(
        &self,
        _change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<Activity, String> {
        if self.away.get() {
            return Err("cannot communicate with server".to_owned());
        }
        self.ended
            .borrow()
            .clone()
            .or_else(|| self.change.borrow().first().cloned())
            .ok_or_else(|| "no such change".to_owned())
    }
}

pub(crate) struct Desktop;

#[async_trait(?Send)]
impl Components for Desktop {
    fn required(&self) -> Vec<Component> {
        Vec::new()
    }

    async fn status(&self, _id: &str) -> ComponentStatus {
        ComponentStatus::Active
    }

    async fn enable(&self, _id: &str) -> Result<(), ComponentError> {
        Ok(())
    }
}

/// Change 3184's install of myna-parakeet: the snap's download, then the
/// model component's. `None` leaves a task out; a task not yet running is
/// `Do`.
pub(crate) fn change(snap: (&str, u64, u64), model: Option<(&str, u64, u64)>) -> Vec<Activity> {
    numbered("3184", snap, model)
}

/// [`change`] under another id: snapd's next change for the snap.
pub(crate) fn numbered(
    id: &str,
    snap: (&str, u64, u64),
    model: Option<(&str, u64, u64)>,
) -> Vec<Activity> {
    let task = |kind: &str, status: &str, label: &str, done: u64, total: u64| {
        serde_json::json!({"kind": kind, "status": status,
            "progress": {"label": label, "done": done, "total": total}})
    };
    let mut tasks = vec![task(
        "download-snap",
        snap.0,
        "myna-parakeet",
        snap.1,
        snap.2,
    )];
    tasks.push(task("mount-snap", "Do", "", 1, 1));
    if let Some((status, done, total)) = model {
        let label = if total > 1 {
            "myna-parakeet+model-parakeet-int8"
        } else {
            ""
        };
        tasks.push(task("download-component", status, label, done, total));
    }
    parse_changes(serde_json::json!([{
        "id": id, "kind": "install-snap", "ready": false, "status": "Doing",
        "summary": "Install \"myna-parakeet\" snap from \"latest/edge/main\" channel",
        "tasks": tasks}]))
    .unwrap()
}

pub(crate) fn settle(duration: Duration) {
    let end = std::time::Instant::now() + duration;
    let context = glib::MainContext::default();
    while std::time::Instant::now() < end {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What the page shows at one point of the install.
pub(crate) struct Shown {
    pub(crate) text: String,
    pub(crate) spinning: bool,
    pub(crate) bar: Option<f64>,
}

/// With `MYNA_PROGRESS_SHOTS`=<dir>, a picture of the wizard at each point:
/// `MYNA_PROGRESS_WIDTH` sets its width (the window is read off the display), `MYNA_PROGRESS_TEXT` the text scale.
pub(crate) fn shoot(ui: &OnboardingUi, index: usize, name: &str) {
    let Some(dir) = std::env::var_os("MYNA_PROGRESS_SHOTS") else {
        return;
    };
    let window = ui.window();
    let file = std::path::Path::new(&dir).join(format!(
        "{index:02}-{}.png",
        name.replace([' ', ',', '/'], "-")
    ));
    // The window sits at the top left of the private display.
    // The main loop keeps turning meanwhile, so the wizard's reads go on.
    let mut child = std::process::Command::new("import")
        .args(["-window", "root", "-crop"])
        .arg(format!("{}x{}+0+0", window.width(), window.height()))
        .arg("+repage")
        .arg(&file)
        .spawn()
        .expect("ImageMagick's import");
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        settle(Duration::from_millis(10));
    };
    assert!(status.success(), "the picture was not taken");
}

pub(crate) fn shown(ui: &OnboardingUi) -> Shown {
    let page = ui.components_page();
    Shown {
        text: page.status_label().label().to_string(),
        spinning: page.status_spinner().is_spinning(),
        // BAR
        bar: page
            .status_progress()
            .is_visible()
            .then(|| page.status_progress().fraction()),
    }
}

/// The wizard on the components step, over the fake snapd.
pub(crate) struct Rig {
    pub(crate) ui: Rc<OnboardingUi>,
    pub(crate) snapd: Snapd,
}

/// Whether the GTK gate is set; a test without it returns early.
pub(crate) fn gated() -> bool {
    if std::env::var_os("MYNA_CONFIG_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_CONFIG_GTK_TESTS=1 under Xvfb");
        return false;
    }
    true
}

/// Open the wizard over a machine with Myna installed and no model, with
/// `running` as the changes snapd already lists. `MYNA_PROGRESS_WIDTH` and
/// `MYNA_PROGRESS_TEXT` set the window's width and the text scale for shots.
pub(crate) fn open(running: Vec<Activity>) -> Rig {
    open_after(running, Vec::new())
}

/// Like [`open`], over a snapd that remembers `history`: its changes,
/// finished ones too, oldest first.
pub(crate) fn open_after(running: Vec<Activity>, history: Vec<Activity>) -> Rig {
    // One process runs several wizards in turn; each is its own application.
    static OPENED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    gtk::init().expect("display");
    adw::init().expect("libadwaita");
    let number = OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let application = adw::Application::builder()
        .application_id(format!("com.canonical.Myna.Config.ProgressTest{number}"))
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let snapd = Snapd::default();
    *snapd.change.borrow_mut() = running;
    *snapd.history.borrow_mut() = history;
    let machine = Machine {
        user_services: true,
        ..Machine::new(
            &[ComponentBuild {
                name: CLIENT_COMPONENT.to_owned(),
                version: "1".to_owned(),
                ..ComponentBuild::default()
            }],
            0,
        )
    };
    let ui = OnboardingUi::present_with_ports(
        &application,
        assess(machine),
        Rc::new(Repository),
        Rc::new(snapd.clone()),
        Rc::new(Desktop),
        None,
        || vec!["en_US".to_owned()],
        Opener::FirstRun,
    );
    if let Some(width) = std::env::var("MYNA_PROGRESS_WIDTH")
        .ok()
        .and_then(|width| width.parse().ok())
    {
        ui.window().set_default_size(width, 640);
    }
    if let Some(scale) = std::env::var("MYNA_PROGRESS_TEXT")
        .ok()
        .and_then(|scale| scale.parse::<f64>().ok())
    {
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "test Xft DPI f64 to GTK i32"
        )]
        let dpi = (96.0 * scale * 1024.0) as i32;
        gtk::Settings::default().unwrap().set_gtk_xft_dpi(dpi);
    }
    ui.set_poll_interval(TICK);
    settle(Duration::from_millis(100));
    // Next leaves the welcome step for the components.
    ui.window().forward_button().emit_clicked();
    settle(Duration::from_millis(400));
    Rig { ui, snapd }
}

impl Rig {
    /// Press Install.
    pub(crate) fn install(&self) {
        self.ui.components_page().install_button().emit_clicked();
    }

    /// Whether Install can be pressed.
    pub(crate) fn can_install(&self) -> bool {
        let page = self.ui.components_page();
        let button = page.install_button();
        button.is_visible() && button.is_sensitive() && button.can_target()
    }

    /// Whether Cancel is offered.
    pub(crate) fn can_cancel(&self) -> bool {
        let button = self.ui.components_page().cancel_button();
        button.is_visible() && button.is_sensitive() && button.can_target()
    }

    /// Whether the header's Back arrow, Escape, Alt+Left and the swipe take
    /// the wizard back from the visible page.
    pub(crate) fn can_go_back(&self) -> bool {
        self.ui
            .window()
            .navigation()
            .visible_page()
            .is_some_and(|page| adw::prelude::NavigationPageExt::can_pop(&page))
    }

    /// Press Cancel.
    pub(crate) fn cancel(&self) {
        self.ui.components_page().cancel_button().emit_clicked();
    }

    /// Put `frame` where snapd's changes read, wait `wait_ms`, and read the
    /// page, logging and shooting it as `name`.
    pub(crate) fn at(
        &self,
        shots: &mut usize,
        name: &str,
        frame: Vec<Activity>,
        wait_ms: u64,
    ) -> Shown {
        *self.snapd.change.borrow_mut() = frame;
        self.look(shots, name, wait_ms)
    }

    /// Like [`Self::look`], once the install has ended and the page offers
    /// Install again, or `deadline` has passed (the look then shows why not).
    pub(crate) fn look_when_offered(
        &self,
        shots: &mut usize,
        name: &str,
        deadline: Duration,
    ) -> Shown {
        let end = std::time::Instant::now() + deadline;
        while !self.can_install() && std::time::Instant::now() < end {
            settle(Duration::from_millis(20));
        }
        self.look(shots, name, 0)
    }

    /// Wait `wait_ms` and read the page.
    pub(crate) fn look(&self, shots: &mut usize, name: &str, wait_ms: u64) -> Shown {
        settle(Duration::from_millis(wait_ms));
        let point = shown(&self.ui);
        eprintln!(
            "{name}: {:?} spinning={} bar={:?} install={} cancel={}",
            point.text,
            point.spinning,
            point.bar,
            self.can_install(),
            self.can_cancel()
        );
        shoot(&self.ui, *shots, name);
        *shots += 1;
        point
    }
}

/// A change snapd has finished as an error, as `snap changes` lists it.
pub(crate) fn failed(summary: &str, err: &str) -> Activity {
    parse_change(serde_json::json!({
        "id": "3185", "kind": "install-snap", "ready": true, "status": "Error",
        "summary": summary, "err": err, "tasks": []}))
    .unwrap()
}

/// A change snapd undid, as `snap changes` lists it: no error message.
pub(crate) fn undone(summary: &str) -> Activity {
    parse_change(serde_json::json!({
        "id": "3185", "kind": "install-snap", "ready": true, "status": "Undone",
        "summary": summary, "tasks": []}))
    .unwrap()
}

/// A change snapd finished well.
pub(crate) fn succeeded(summary: &str) -> Activity {
    parse_change(serde_json::json!({
        "id": "3186", "kind": "install-snap", "ready": true, "status": "Done",
        "summary": summary, "tasks": []}))
    .unwrap()
}

/// `snap install` failing, as the set-up reports it: its stderr.
pub(crate) fn snap_failure(stderr: &str) -> SystemConfiguratorError {
    SystemConfiguratorError::Execution {
        step: myna_control::ports::FailedStep::Command {
            executable: "snap".to_owned(),
            arguments: vec![
                "install".to_owned(),
                "--channel=latest/edge/main".to_owned(),
                "myna-parakeet".to_owned(),
            ],
            exit_status: Some(1),
            stderr: stderr.to_owned(),
        },
        message: stderr.trim().to_owned(),
    }
}

/// An install whose model download has fetched `done` of [`MODEL`].
pub(crate) fn downloading(done: u64) -> Vec<Activity> {
    change(("Done", SNAP, SNAP), Some(("Doing", done, MODEL)))
}
