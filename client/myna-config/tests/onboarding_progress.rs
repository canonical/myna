//! What the component step shows while snapd installs the model, replaying
//! the task sequence of change 3184 (2026-12-12, first install from the edge
//! PPA): the snap downloads, then the model component's task sits at 1/1
//! with no bytes for 2.5 minutes, then bytes arrive. Charles saw the
//! percentage vanish and the page read as stuck.

#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration test helpers"
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use gtk4::prelude::*;
use gtk4::{self as gtk, glib};
use libadwaita as adw;
use myna_config::active_backend::SwitchPlan;
use myna_config::backend_apply::ApplyPreview;
use myna_config::command::CancellationToken;
use myna_config::diagnostics::InstalledSnap;
use myna_config::domain::{
    ActiveBackendState, BackendIdentity, BackendSnapshot, BackendSurfaceError, CommandResult,
    ConnectionSnapshot,
};
use myna_config::onboarding::{assess, Machine, MYNA_SNAP};
use myna_config::onboarding_ui::{OnboardingUi, Opener};
use myna_config::ports::{
    BackendRepository, SetUpPlan, SystemConfigurator, SystemConfiguratorError,
    SystemConfiguratorFailure,
};
use myna_config::snap_changes::{parse_changes, ChangeInProgress};
use myna_platform::components::{Component, ComponentError, ComponentStatus, Components};

const SNAP: u64 = 46_194_688;
const MODEL: u64 = 729_399_296;
const TICK: Duration = Duration::from_millis(20);

struct Repository;

#[async_trait(?Send)]
impl BackendRepository for Repository {
    async fn installed_snaps(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<InstalledSnap>, BackendSurfaceError> {
        Ok(vec![InstalledSnap {
            name: MYNA_SNAP.to_owned(),
            version: "1".to_owned(),
            ..InstalledSnap::default()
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
struct Snapd {
    change: Rc<RefCell<Vec<ChangeInProgress>>>,
    finished: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl SystemConfigurator for Snapd {
    async fn execute_backend_switch(
        &self,
        _plan: &SwitchPlan,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        unreachable!("an install switches nothing")
    }

    async fn restart_myna(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Ok(())
    }

    async fn apply_backend_config(
        &self,
        _preview: &ApplyPreview,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        unreachable!("an install applies nothing")
    }

    async fn changes_in_progress(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, String> {
        Ok(self.change.borrow().clone())
    }

    async fn user_daemons_enabled(&self, _cancellation: CancellationToken) -> Result<bool, String> {
        Ok(true)
    }

    async fn set_up(
        &self,
        _plan: &SetUpPlan,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        while !self.finished.get() {
            glib::timeout_future(TICK).await;
        }
        Ok(())
    }

    async fn install_snap(
        &self,
        _snap: &str,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        unreachable!("the set-up installs")
    }

    async fn snap_change(
        &self,
        _change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<ChangeInProgress, String> {
        unreachable!("the set-up reads the list")
    }
}

struct Desktop;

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
fn change(snap: (&str, u64, u64), model: Option<(&str, u64, u64)>) -> Vec<ChangeInProgress> {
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
        "id": "3184", "kind": "install-snap", "ready": false, "status": "Doing",
        "summary": "Install \"myna-parakeet\" snap from \"latest/edge/main\" channel",
        "tasks": tasks}]))
    .unwrap()
}

fn settle(duration: Duration) {
    let end = std::time::Instant::now() + duration;
    let context = glib::MainContext::default();
    while std::time::Instant::now() < end {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What the page shows at one point of the install.
struct Shown {
    text: String,
    spinning: bool,
    bar: Option<f64>,
}

/// With MYNA_PROGRESS_SHOTS=<dir>, a picture of the wizard at each point:
/// MYNA_PROGRESS_WIDTH sets its width (the window is read off the display), MYNA_PROGRESS_TEXT the text scale.
fn shoot(ui: &OnboardingUi, index: usize, name: &str) {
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

fn shown(ui: &OnboardingUi) -> Shown {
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

#[test]
fn the_page_keeps_its_place_while_the_store_has_not_started_the_model() {
    if std::env::var_os("MYNA_CONFIG_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_CONFIG_GTK_TESTS=1 under Xvfb");
        return;
    }
    gtk::init().expect("display");
    adw::init().expect("libadwaita");
    let application = adw::Application::builder()
        .application_id("com.canonical.Myna.Config.ProgressTest")
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let snapd = Snapd::default();
    let machine = Machine {
        user_daemons: true,
        ..Machine::new(
            &[InstalledSnap {
                name: MYNA_SNAP.to_owned(),
                version: "1".to_owned(),
                ..InstalledSnap::default()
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
        gtk::Settings::default()
            .unwrap()
            .set_gtk_xft_dpi((96.0 * scale * 1024.0) as i32);
    }
    ui.set_poll_interval(TICK);
    settle(Duration::from_millis(100));
    // Next leaves the welcome step for the components.
    ui.window().forward_button().emit_clicked();
    settle(Duration::from_millis(400));
    let page = ui.components_page();
    page.install_button().emit_clicked();

    let mut points: Vec<(&str, Shown)> = Vec::new();
    let mut at = |name: &'static str, frame: Vec<ChangeInProgress>, wait: u64| {
        *snapd.change.borrow_mut() = frame;
        settle(Duration::from_millis(wait));
        let point = shown(&ui);
        eprintln!(
            "{name}: {:?} spinning={} bar={:?}",
            point.text, point.spinning, point.bar
        );
        shoot(&ui, points.len(), name);
        points.push((name, point));
    };
    // The prompt is answered; snapd has planned nothing yet.
    at("start", Vec::new(), 100);
    at("snap 50%", change(("Doing", SNAP / 2, SNAP), None), 100);
    at("snap done", change(("Done", SNAP, SNAP), None), 100);
    // The component's task runs at 1/1, labelless, with no bytes.
    let quiet = || change(("Done", SNAP, SNAP), Some(("Doing", 1, 1)));
    at("model 1/1, just started", quiet(), 60);
    at("model 1/1, quiet for a while", quiet(), 600);
    at(
        "model bytes",
        change(("Done", SNAP, SNAP), Some(("Doing", MODEL / 10, MODEL))),
        100,
    );
    at(
        "model half",
        change(("Done", SNAP, SNAP), Some(("Doing", MODEL / 2, MODEL))),
        100,
    );
    at(
        "model done, mounting",
        change(("Done", SNAP, SNAP), Some(("Done", MODEL, MODEL))),
        100,
    );
    snapd.change.borrow_mut().clear();
    snapd.finished.set(true);
    settle(Duration::from_millis(100));
    ui.window().close();

    let mut previous = 0.0;
    for (name, point) in &points {
        assert!(
            point.text.contains("speech-to-text model") && point.spinning,
            "{name}: the page names no step: {:?}",
            point.text
        );
        if name.starts_with("model") && !name.ends_with("mounting") {
            assert!(
                point.text.contains('%') || point.text.contains("store"),
                "{name}: the page shows no position: {:?}",
                point.text
            );
        }
        // BAR
        let bar = point.bar.unwrap_or_else(|| panic!("{name}: no bar"));
        assert!(bar >= previous, "{name}: the bar went back to {bar}");
        previous = bar;
    }
    let by = |name: &str| &points.iter().find(|(n, _)| *n == name).unwrap().1;
    assert!(
        by("model 1/1, quiet for a while").text.contains("store"),
        "a quiet download does not say it waits for the store: {:?}",
        by("model 1/1, quiet for a while").text
    );
    assert!(
        !by("model 1/1, just started").text.contains("store"),
        "a download just started already blames the store: {:?}",
        by("model 1/1, just started").text
    );
    assert!(
        !by("model bytes").text.contains("store"),
        "bytes arrive and the page still waits: {:?}",
        by("model bytes").text
    );
}
