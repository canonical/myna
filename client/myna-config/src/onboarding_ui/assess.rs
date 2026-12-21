use std::time::Duration;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use myna_platform::components::{Components, Purpose};

use myna_control::command::CancellationToken;
use myna_control::domain::BackendSurfaceError;
use myna_control::onboarding::{Component, ComponentState, Machine, assess};
use myna_control::ports::BackendRepository;
use myna_control::runtime::{PackageRuntime, Prerequisite};

use super::OnboardingUi;

/// Wait for the restarted daemon, a new owner of its name, so the shortcut
/// step arrives showing the key rather than "not running". A daemon that does
/// not start in time is left for that step to show.
pub(super) async fn wait_for_daemon(ui: &std::rc::Weak<OnboardingUi>, previous: Option<String>) {
    let mut waited = Duration::ZERO;
    loop {
        let Some(strong) = ui.upgrade() else {
            return;
        };
        // Closing the wizard takes the cancellation.
        if strong.setup_cancellation.borrow().is_none() {
            return;
        }
        if let Some(owner) = strong.shortcut.owner() {
            if Some(&owner) != previous.as_ref() {
                return;
            }
        }
        if waited >= strong.daemon_start_timeout.get() {
            strong.log("setup: the daemon did not claim its name in time");
            return;
        }
        drop(strong);
        let interval = Duration::from_millis(100);
        glib::timeout_future(interval).await;
        waited += interval;
    }
}

/// Ask the desktop's session manager to log out, which confirms with the
/// user. Without one, or when it refuses, a toast says so.
pub(crate) fn log_out(overlay: &adw::ToastOverlay) {
    let overlay = overlay.clone();
    glib::spawn_future_local(async move {
        let Some(logout) = crate::platform::Platform::current().logout() else {
            overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                "Log out from your desktop's menu.",
            )));
            return;
        };
        if let Err(error) = logout.log_out().await {
            glib::g_warning!(crate::LOG_DOMAIN, "log out: {error}");
            overlay.add_toast(crate::ui::error_toast(&gettextrs::gettext(
                "Could not ask the desktop to log out.",
            )));
        }
    });
}

/// One assessment of what dictation is missing on this machine: one `snap
/// list`, one discovery, snapd's flags over its socket and one call to
/// gnome-shell. A surface that cannot be read counts as nothing found, which
/// opens the wizard: the flow then shows what it could not verify rather than
/// a settings window with no backends and no explanation.
pub async fn assess_machine(
    repository: &dyn BackendRepository,
    runtime: &dyn PackageRuntime,
    desktop: &dyn Components,
) -> Vec<Component> {
    let (components, problem) = read_machine(repository, runtime, desktop).await;
    let found = problem.unwrap_or_else(|| describe(&components));
    glib::g_message!(crate::LOG_DOMAIN, "onboarding assessment: {found}");
    components
}

/// What one read finds: the components and what it could not read.
pub(super) type Reading = (Vec<Component>, Option<String>);

/// [`assess_machine`] and what it could not read.
pub(super) async fn read_machine(
    repository: &dyn BackendRepository,
    runtime: &dyn PackageRuntime,
    desktop: &dyn Components,
) -> Reading {
    let cancellation = CancellationToken::new();
    let mut problems = Vec::new();
    let user_daemons = match runtime.prerequisites(cancellation.clone()).await {
        Ok(states) => states
            .iter()
            .filter(|state| state.prerequisite == Prerequisite::UserServices)
            .all(|state| state.met),
        Err(error) => {
            problems.push(error);
            false
        }
    };
    let installed = repository
        .installed_snaps(cancellation.clone())
        .await
        .unwrap_or_else(|error| {
            problems.push(reason(&error));
            Vec::new()
        });
    let backends = repository.discover(cancellation).await.map_or_else(
        |error| {
            problems.push(reason(&error));
            0
        },
        |snapshot| snapshot.backends().len(),
    );
    problems.dedup();
    // snapd's own words, for the log; the step shows a plain sentence.
    let problem = (!problems.is_empty()).then(|| problems.join("; "));
    let mut machine = Machine {
        user_daemons,
        ..Machine::new(&installed, backends)
    };
    for component in desktop.required() {
        let status = desktop.status(&component.id).await;
        match component.purpose {
            Purpose::StatusSurface => machine.status_surface = status,
            Purpose::TextInput => machine.input_method = Some(status),
        }
    }
    (assess(machine), problem)
}

/// What snap said, which names the cause, over how it exited.
fn reason(error: &BackendSurfaceError) -> String {
    match error.stderr().trim() {
        "" => error.message().to_owned(),
        stderr => stderr.to_owned(),
    }
}

pub(super) fn describe(components: &[Component]) -> String {
    components
        .iter()
        .map(|component| {
            let state = match component.state {
                ComponentState::Satisfied => "found".to_owned(),
                ComponentState::AfterRelogin => "found, after a re-login".to_owned(),
                ComponentState::Missing => "missing".to_owned(),
                ComponentState::Unavailable(why) => format!("unavailable ({why:?})"),
            };
            format!("{:?} {state}", component.id)
        })
        .collect::<Vec<_>>()
        .join(", ")
}
