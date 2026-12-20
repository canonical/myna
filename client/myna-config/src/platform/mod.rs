//! Myna Settings' backends for the desktop it runs on, and the one place that
//! picks them.
//!
//! The rest of the application names `myna-platform` contracts, never a
//! desktop: [`Platform`] is built once from the session's [`Profile`].

use std::cell::OnceCell;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use libadwaita as adw;
use myna_freedesktop::portal::{AccentFrom, PortalAppearance};
use myna_platform::activation::{Activation, ActivationError};
use myna_platform::appearance::Appearance;
use myna_platform::components::{
    Component, ComponentError, ComponentStatus, Components, Purpose, StepKind,
};
use myna_platform::logout::Logout;
use myna_platform::{Profile, SessionEnv};
use myna_platform_linux::activation::gnome::GnomeActivation;
use myna_platform_linux::activation::kde::KglobalaccelActivation;
use myna_platform_linux::activation::xfce::XfconfActivation;
use myna_platform_linux::activation::xfconf::Xfconf;

use crate::onboarding::ExtensionReport;
use crate::ports::{FailedStep, SystemConfiguratorError};

pub mod appearance;
pub mod logout;

/// The backends of one desktop, as Settings uses them.
pub struct Platform {
    profile: Profile,
    activation: Option<Rc<dyn Activation>>,
    components: Rc<dyn Components>,
    /// Built on first use: it asks the settings portal.
    appearance: OnceCell<Rc<dyn Appearance>>,
}

impl std::fmt::Debug for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Platform").finish_non_exhaustive()
    }
}

impl Platform {
    /// The backends `profile` names.
    pub fn for_profile(profile: Profile) -> Self {
        let (activation, components): (Option<Rc<dyn Activation>>, Rc<dyn Components>) =
            match profile {
                Profile::Gnome => (
                    GnomeActivation::open().map(|activation| {
                        let activation: Rc<dyn Activation> = Rc::new(activation);
                        activation
                    }),
                    Rc::new(myna_platform_linux::components::gnome::GnomeComponents::new()),
                ),
                Profile::Xfce => (
                    opened(XfconfActivation::open()),
                    Rc::new(myna_platform_linux::components::xfce::XfceComponents::new(
                        commands(),
                    )),
                ),
                Profile::Kde => (
                    opened(KglobalaccelActivation::open()),
                    Rc::new(myna_platform_linux::components::kde::KdeComponents::new(
                        commands(),
                    )),
                ),
                Profile::Generic => (None, Rc::new(NoComponents)),
            };
        Self {
            profile,
            activation,
            components,
            appearance: OnceCell::new(),
        }
    }

    /// The profile of this process's session. `MYNA_PLATFORM` overrides it for
    /// tests; a value naming no profile is reported and read as the generic
    /// one.
    pub fn select(env: &SessionEnv) -> Self {
        let profile = Profile::select(env).unwrap_or_else(|error| {
            gio::glib::g_warning!(crate::LOG_DOMAIN, "{error}");
            Profile::Generic
        });
        Self::for_profile(profile)
    }

    /// This process's platform, built on first use.
    pub fn current() -> Rc<Self> {
        thread_local! {
            static CURRENT: Rc<Platform> = Rc::new(Platform::select(&SessionEnv::from_process()));
        }
        CURRENT.with(Rc::clone)
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// The dictation shortcut, where the desktop has one Myna can manage.
    pub fn activation(&self) -> Option<Rc<dyn Activation>> {
        self.activation.clone()
    }

    /// The desktop's reduced-motion and high-contrast preferences: the
    /// settings portal's, and what GTK (and xfconf on Xfce) says where it
    /// states none.
    pub fn appearance(&self) -> Rc<dyn Appearance> {
        Rc::clone(self.appearance.get_or_init(|| {
            let gtk: Rc<dyn Appearance> = match self.profile {
                Profile::Xfce => Rc::new(match Xfconf::session("xsettings") {
                    Ok(xfconf) => appearance::GtkAppearance::with_xfconf(xfconf),
                    Err(_) => appearance::GtkAppearance::default(),
                }),
                Profile::Gnome | Profile::Kde | Profile::Generic => {
                    Rc::new(appearance::GtkAppearance::default())
                }
            };
            PortalAppearance::session(gtk, AccentFrom::Portal)
        }))
    }

    /// The colour scheme libadwaita should take. On GNOME its settings portal
    /// drives it already; elsewhere nothing does, so the desktop's theme is
    /// fed in (Xfce's `Greybird-dark` would otherwise stay light).
    pub fn color_scheme(&self) -> adw::ColorScheme {
        match self.profile {
            Profile::Xfce | Profile::Kde | Profile::Generic
                if self.appearance().read().prefers_dark =>
            {
                adw::ColorScheme::ForceDark
            }
            Profile::Gnome | Profile::Xfce | Profile::Kde | Profile::Generic => {
                adw::ColorScheme::Default
            }
        }
    }

    /// Whether a clipboard output can be chosen here, or why not: the
    /// desktop's owner for it (`myna_platform::clipboard::host`) must be
    /// running.
    pub fn clipboard(&self) -> Result<(), crate::graphs_view::ClipboardWhy> {
        use myna_platform::clipboard::Host;
        let host = myna_platform::clipboard::host(self.profile);
        let running = match host {
            Some(Host::ShellExtension) => matches!(
                myna_platform_linux::components::gnome::extension_report(crate::onboarding::SHELL_EXTENSION_UUID),
                ExtensionReport::Known { ref state, .. } if state == "active"
            ),
            Some(Host::StatusSurface) => self.components.required().iter().any(|component| {
                component.purpose == Purpose::StatusSurface
                    && immediately(self.components.status(&component.id))
                        == Some(ComponentStatus::Active)
            }),
            None => false,
        };
        crate::graphs_view::clipboard_offer(host, running)
    }

    /// The desktop's session manager, where Myna knows it.
    pub fn logout(&self) -> Option<Rc<dyn Logout>> {
        match self.profile {
            Profile::Gnome => Some(Rc::new(logout::SessionLogout::gnome())),
            Profile::Kde => Some(Rc::new(logout::SessionLogout::kde())),
            Profile::Xfce => Some(Rc::new(logout::SessionLogout::xfce())),
            Profile::Generic => None,
        }
    }

    /// What this desktop needs outside Myna's own processes.
    pub fn components(&self) -> Rc<dyn Components> {
        Rc::clone(&self.components)
    }

    /// What Diagnostics says of the desktop: gnome-shell's version and its own
    /// account of the extension where there is one, else each required
    /// component's status.
    pub fn diagnostics(&self) -> DesktopDiagnostics {
        if self.profile == Profile::Gnome {
            return DesktopDiagnostics {
                shell: myna_platform_linux::components::gnome::shell_version(),
                extension: Some(myna_platform_linux::components::gnome::extension_report(
                    crate::onboarding::SHELL_EXTENSION_UUID,
                )),
                components: Vec::new(),
            };
        }
        let components = self
            .components
            .required()
            .into_iter()
            .map(|component| ComponentFact {
                purpose: component.purpose,
                status: immediately(self.components.status(&component.id))
                    .unwrap_or(ComponentStatus::Unavailable),
            })
            .collect();
        DesktopDiagnostics {
            shell: None,
            extension: None,
            components,
        }
    }
}

/// One component's status, as Diagnostics reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentFact {
    pub purpose: Purpose,
    pub status: ComponentStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopDiagnostics {
    pub shell: Option<String>,
    pub extension: Option<ExtensionReport>,
    pub components: Vec<ComponentFact>,
}

fn commands() -> Arc<dyn crate::command::CommandRunner> {
    Arc::new(crate::command::GioCommandRunner)
}

/// A backend that could not reach its desktop is reported and left out.
fn opened(
    activation: Result<impl Activation + 'static, ActivationError>,
) -> Option<Rc<dyn Activation>> {
    activation
        .map(|activation| {
            let activation: Rc<dyn Activation> = Rc::new(activation);
            activation
        })
        .map_err(|error| gio::glib::g_warning!(crate::LOG_DOMAIN, "no desktop shortcuts: {error}"))
        .ok()
}

/// A desktop Myna knows nothing about needs nothing from it.
struct NoComponents;

#[async_trait(?Send)]
impl Components for NoComponents {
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

/// `future`'s output if it is ready without waiting on anything. The Xfce
/// statuses read files and answer at once; Diagnostics builds its page
/// synchronously and must not spin the main loop to wait for one.
fn immediately<T>(future: impl Future<Output = T>) -> Option<T> {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    }
}

/// Turn on what owns the clipboard for Myna: the component hosting the
/// status surface, which is the GNOME extension, the HUD host elsewhere.
pub async fn enable_clipboard_host(components: &dyn Components) -> Result<(), ComponentError> {
    let host = components
        .required()
        .into_iter()
        .find(|component| component.purpose == Purpose::StatusSurface);
    match host {
        Some(component) => components.enable(&component.id).await,
        None => Err(ComponentError::Unknown("the clipboard's owner".into())),
    }
}

/// A failed component step as the failure report names it: a call as a
/// D-Bus call, a setting as a setting, a command with its executable.
pub fn step_failure(error: ComponentError) -> SystemConfiguratorError {
    match error {
        ComponentError::Cancelled => SystemConfiguratorError::Cancelled,
        ComponentError::Unknown(id) => SystemConfiguratorError::Execution {
            step: FailedStep::Setting { key: id.clone() },
            message: format!("{id} is not a component of this desktop"),
        },
        ComponentError::Failed {
            kind,
            step,
            message,
        } => match kind {
            StepKind::Call => SystemConfiguratorError::dbus_execution(step, message),
            StepKind::Setting => SystemConfiguratorError::setting_execution(step, message),
            StepKind::Command => {
                let mut words = step.split_whitespace().map(str::to_owned);
                let executable = words.next().unwrap_or_default();
                SystemConfiguratorError::execution(
                    executable,
                    words.collect(),
                    None,
                    message.clone(),
                    message,
                )
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_call_is_reported_as_the_call() {
        let error = step_failure(ComponentError::Failed {
            kind: StepKind::Call,
            step: "org.gnome.Shell.Extensions.EnableExtension(\"myna-shell@canonical.com\")".into(),
            message: "gnome-shell did not start it".into(),
        });
        assert_eq!(
            crate::backend_ui::system_error_details(&error),
            "D-Bus call: org.gnome.Shell.Extensions.EnableExtension(\"myna-shell@canonical.com\")\n\
             Message: gnome-shell did not start it"
        );
    }

    #[test]
    fn a_failed_step_is_reported_as_what_it_was() {
        let failure = |kind, step: &str| {
            step_failure(ComponentError::Failed {
                kind,
                step: step.to_owned(),
                message: "no".to_owned(),
            })
        };
        assert_eq!(
            failure(
                StepKind::Call,
                "org.gnome.Shell.Extensions.EnableExtension(\"x\")"
            )
            .step(),
            Some(&FailedStep::DBus {
                call: "org.gnome.Shell.Extensions.EnableExtension(\"x\")".into()
            })
        );
        assert_eq!(
            failure(StepKind::Setting, "org.gnome.shell enabled-extensions").step(),
            Some(&FailedStep::Setting {
                key: "org.gnome.shell enabled-extensions".into()
            })
        );
        assert_eq!(
            failure(StepKind::Command, "im-config -w ibus").step(),
            Some(&FailedStep::Command {
                executable: "im-config".into(),
                arguments: vec!["-w".into(), "ibus".into()],
                exit_status: None,
                stderr: "no".into(),
            })
        );
        assert_eq!(
            step_failure(ComponentError::Cancelled),
            SystemConfiguratorError::Cancelled
        );
    }

    struct Enabling(std::cell::RefCell<Vec<String>>);

    #[async_trait(?Send)]
    impl Components for Enabling {
        fn required(&self) -> Vec<Component> {
            vec![
                Component {
                    id: "ibus".into(),
                    purpose: Purpose::TextInput,
                },
                Component {
                    id: "surface".into(),
                    purpose: Purpose::StatusSurface,
                },
            ]
        }
        async fn status(&self, _id: &str) -> ComponentStatus {
            ComponentStatus::Inactive
        }
        async fn enable(&self, id: &str) -> Result<(), ComponentError> {
            self.0.borrow_mut().push(id.to_owned());
            Ok(())
        }
    }

    #[test]
    fn the_clipboard_is_turned_on_through_the_status_surface_component() {
        let components = Enabling(std::cell::RefCell::default());
        let done = immediately(enable_clipboard_host(&components));
        assert_eq!(done, Some(Ok(())));
        assert_eq!(*components.0.borrow(), ["surface"]);
    }

    #[test]
    fn a_desktop_with_no_owner_to_turn_on_says_so() {
        let done = immediately(enable_clipboard_host(&NoComponents));
        assert!(matches!(done, Some(Err(ComponentError::Unknown(_)))));
    }

    #[test]
    fn only_a_status_that_is_ready_at_once_is_read() {
        assert_eq!(immediately(async { 7 }), Some(7));
        assert_eq!(immediately(std::future::pending::<u8>()), None);
    }

    #[test]
    fn a_desktop_myna_does_not_know_needs_nothing_from_it() {
        let platform = Platform::for_profile(Profile::Generic);
        assert!(format!("{platform:?}").contains("Platform"));
        assert_eq!(platform.profile(), Profile::Generic);
        assert!(platform.activation().is_none());
        assert_eq!(
            platform.components().required(),
            <[Component; 0]>::default()
        );
        assert_eq!(platform.diagnostics(), DesktopDiagnostics::default());
    }

    #[test]
    fn plasma_needs_ibus_as_kwins_input_method_and_the_hud_host() {
        let platform = Platform::for_profile(Profile::Kde);
        let required = platform.components().required();
        let purposes = [Purpose::TextInput, Purpose::StatusSurface];
        assert_eq!(
            required
                .iter()
                .map(|c| (c.id.as_str(), c.purpose))
                .collect::<Vec<_>>(),
            [
                myna_platform_linux::components::host::IBUS,
                myna_platform_linux::components::host::HUD_HOST_AUTOSTART
            ]
            .into_iter()
            .zip(purposes)
            .collect::<Vec<_>>()
        );
        let diagnostics = platform.diagnostics();
        assert_eq!(diagnostics.shell, None);
        assert_eq!(
            diagnostics
                .components
                .iter()
                .map(|c| c.purpose)
                .collect::<Vec<_>>(),
            purposes
        );
    }

    #[test]
    fn a_dark_theme_darkens_settings_except_where_gnome_drives_it() {
        use gtk4 as gtk;
        crate::ui::on_gtk_thread(|| {
            gtk::init().expect("display");
            adw::init().expect("libadwaita");
            let settings = gtk::Settings::default().expect("display");
            // The session's settings portal outranks the GTK theme and
            // answers from the host's own dark preference.
            let scheme = |profile| {
                let platform = Platform::for_profile(profile);
                let gtk: Rc<dyn Appearance> = Rc::new(appearance::GtkAppearance::default());
                drop(platform.appearance.set(gtk));
                platform.color_scheme()
            };
            settings.set_gtk_theme_name(Some("Greybird-dark"));
            assert_eq!(scheme(Profile::Generic), adw::ColorScheme::ForceDark);
            assert_eq!(scheme(Profile::Kde), adw::ColorScheme::ForceDark);
            assert_eq!(scheme(Profile::Gnome), adw::ColorScheme::Default);
            settings.set_gtk_theme_name(Some("Greybird"));
            assert_eq!(scheme(Profile::Generic), adw::ColorScheme::Default);
        });
    }

    #[test]
    fn a_profile_named_by_nothing_known_is_the_generic_one() {
        let env =
            SessionEnv::from_vars(|name| (name == "MYNA_PLATFORM").then(|| "cinnamon".to_owned()));
        assert_eq!(Platform::select(&env).profile(), Profile::Generic);
        let env = SessionEnv::from_vars(|name| {
            (name == "XDG_CURRENT_DESKTOP").then(|| "X-Cinnamon".to_owned())
        });
        assert_eq!(Platform::select(&env).profile(), Profile::Generic);
    }
}
