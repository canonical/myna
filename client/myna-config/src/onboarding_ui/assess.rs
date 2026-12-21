use std::time::Duration;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use myna_platform::components::{Components, Purpose};

use myna_control::command::CancellationToken;
use myna_control::domain::BackendSurfaceError;
use myna_control::onboarding::{Component, ComponentId, ComponentState, Machine, assess};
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
    let mut reported = None;
    let user_services = match runtime.prerequisites(cancellation.clone()).await {
        Ok(states) => {
            reported = Some(
                states
                    .iter()
                    .map(|state| state.prerequisite)
                    .collect::<Vec<_>>(),
            );
            states
                .iter()
                .filter(|state| state.prerequisite == Prerequisite::UserServices)
                .all(|state| state.met)
        }
        Err(error) => {
            problems.push(error);
            false
        }
    };
    let installs = runtime.capabilities().can_install_providers;
    let installed = repository
        .installed_components(cancellation.clone())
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
        user_services,
        ..Machine::new(&installed, backends)
    };
    for component in desktop.required() {
        let status = desktop.status(&component.id).await;
        match component.purpose {
            Purpose::StatusSurface => machine.status_surface = status,
            Purpose::TextInput => machine.input_method = Some(status),
        }
    }
    let mut components = assess(machine);
    // Only what the runtime asks for: a prerequisite it reports, the app and
    // a model where it installs them, and what the desktop needs.
    components.retain(|component| match component.id {
        // A runtime that cannot be read still shows it, as missing.
        ComponentId::UserServices => reported
            .as_ref()
            .is_none_or(|reported| reported.contains(&Prerequisite::UserServices)),
        ComponentId::Client | ComponentId::Model => installs,
        ComponentId::InputMethod | ComponentId::StatusSurface => true,
    });
    (components, problem)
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

#[cfg(test)]
mod tests {
    use super::*;
    use myna_control::adapters::native::NativeRuntime;
    use myna_control::domain::{ActiveBackendState, BackendSnapshot, ConnectionSnapshot};
    use myna_control::runtime::{PrerequisiteState, RuntimeCapabilities, RuntimeKind};
    use myna_platform::components::{Component, ComponentError, ComponentStatus};

    struct Nothing;

    #[async_trait::async_trait(?Send)]
    impl BackendRepository for Nothing {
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
            _backend: &myna_control::domain::BackendIdentity,
            _cancellation: CancellationToken,
        ) -> BackendSnapshot {
            unreachable!("no backend is discovered")
        }

        async fn refresh(
            &self,
            cancellation: CancellationToken,
        ) -> Result<ConnectionSnapshot, BackendSurfaceError> {
            self.discover(cancellation).await
        }
    }

    struct Desktop;

    #[async_trait::async_trait(?Send)]
    impl Components for Desktop {
        fn required(&self) -> Vec<Component> {
            Vec::new()
        }

        async fn status(&self, _id: &str) -> ComponentStatus {
            ComponentStatus::Unavailable
        }

        async fn enable(&self, id: &str) -> Result<(), ComponentError> {
            Err(ComponentError::Unknown(id.to_owned()))
        }
    }

    /// A runtime that installs and asks for user services, as a snap does.
    struct Installs;

    #[async_trait::async_trait(?Send)]
    impl PackageRuntime for Installs {
        fn kind(&self) -> RuntimeKind {
            RuntimeKind::Snap
        }

        fn capabilities(&self) -> RuntimeCapabilities {
            RuntimeCapabilities::ALL
        }

        async fn prerequisites(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<Vec<PrerequisiteState>, String> {
            Ok(vec![PrerequisiteState {
                prerequisite: Prerequisite::UserServices,
                met: false,
            }])
        }

        async fn switch_connection(
            &self,
            plan: &myna_control::active_backend::SwitchPlan,
            cancellation: CancellationToken,
        ) -> Result<
            Vec<myna_control::domain::CommandResult>,
            myna_control::ports::SystemConfiguratorFailure,
        > {
            NativeRuntime::read_only()
                .switch_connection(plan, cancellation)
                .await
        }

        async fn restart_daemon(
            &self,
            cancellation: CancellationToken,
        ) -> Result<(), myna_control::ports::SystemConfiguratorError> {
            NativeRuntime::read_only()
                .restart_daemon(cancellation)
                .await
        }

        async fn configure_backend(
            &self,
            preview: &myna_control::backend_apply::ApplyPreview,
            cancellation: CancellationToken,
        ) -> Result<
            Vec<myna_control::domain::CommandResult>,
            myna_control::ports::SystemConfiguratorFailure,
        > {
            NativeRuntime::read_only()
                .configure_backend(preview, cancellation)
                .await
        }

        async fn set_up(
            &self,
            plan: &myna_control::runtime::SetUpPlan,
            cancellation: CancellationToken,
        ) -> Result<(), myna_control::ports::SystemConfiguratorError> {
            NativeRuntime::read_only().set_up(plan, cancellation).await
        }

        async fn install_provider(
            &self,
            provider: &str,
            cancellation: CancellationToken,
        ) -> Result<Option<String>, myna_control::ports::SystemConfiguratorError> {
            NativeRuntime::read_only()
                .install_provider(provider, cancellation)
                .await
        }

        async fn activity(
            &self,
            activity: &str,
            cancellation: CancellationToken,
        ) -> Result<myna_control::activity::Activity, String> {
            NativeRuntime::read_only()
                .activity(activity, cancellation)
                .await
        }
    }

    fn read(runtime: &dyn PackageRuntime) -> Vec<ComponentId> {
        let context = glib::MainContext::new();
        let (components, _problem) = context.block_on(read_machine(&Nothing, runtime, &Desktop));
        components.iter().map(|component| component.id).collect()
    }

    #[test]
    fn a_runtime_that_installs_asks_for_its_prerequisite_the_app_and_a_model() {
        assert_eq!(
            read(&Installs),
            [
                ComponentId::UserServices,
                ComponentId::Client,
                ComponentId::Model,
                ComponentId::StatusSurface
            ]
        );
    }

    #[test]
    fn a_runtime_that_installs_nothing_asks_for_nothing_the_desktop_does_not() {
        assert_eq!(
            read(&NativeRuntime::read_only()),
            [ComponentId::StatusSurface]
        );
    }
}
