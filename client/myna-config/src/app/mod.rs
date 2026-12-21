mod settings_page;

pub(crate) use self::settings_page::build_myna_page;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::APP_ID;
use crate::ui;
use myna_control::adapters::client_settings::GioClientSettings;
use myna_control::myna_settings::{MynaSettingsController, PersistenceWriter};
use myna_control::onboarding::needs_onboarding;
use myna_control::ports::ClientSettings;

const ICON_RESOURCES: &str = "/com/canonical/Myna/Config/icons";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppearancePolicy {
    pub reduced_motion: bool,
    pub high_contrast: bool,
}

pub const fn appearance_policy(animations_enabled: bool, high_contrast: bool) -> AppearancePolicy {
    AppearancePolicy {
        reduced_motion: !animations_enabled,
        high_contrast,
    }
}

pub fn run() -> glib::ExitCode {
    run_with(&[])
}

/// Run, with `files` to transcribe as the file manager's Open With sends them.
pub fn run_with(files: &[String]) -> glib::ExitCode {
    ui::register_resources();
    // libadwaita replaces the GTK theme name as it starts; keep the desktop's.
    if gtk::init().is_ok() {
        crate::platform::appearance::remember_startup_theme();
    }
    let application = new_application(APP_ID);
    application.connect_activate(build_window);
    application.connect_open(|application, files, _| {
        crate::transcribe_ui::open(files);
        application.activate();
    });
    let program = std::env::args().next().unwrap_or_default();
    let args: Vec<&str> = std::iter::once(program.as_str())
        .chain(files.iter().map(String::as_str))
        .collect();
    application.run_with_args(&args)
}

fn new_application(application_id: &str) -> adw::Application {
    let application = adw::Application::builder()
        .application_id(application_id)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    application.set_accels_for_action("window.close", &["<Control>w"]);
    // `Application::quit` destroys windows without their close requests,
    // which is where an in-flight operation is abandoned.
    let quit = gio::ActionEntry::builder("quit")
        .activate(|application: &adw::Application, _, _| {
            for window in application.windows() {
                window.close();
            }
        })
        .build();
    let about = gio::ActionEntry::builder("about")
        .activate(|application: &adw::Application, _, _| present_about(application))
        .build();
    application.add_action_entries([quit, about]);
    application.set_accels_for_action("app.quit", &["<Control>q"]);
    application.set_accels_for_action("win.refresh", &["<Control>r"]);
    application
}

fn present_about(application: &adw::Application) {
    let dialog = adw::AboutDialog::builder()
        .application_name(gettextrs::gettext("Myna Settings"))
        .application_icon(APP_ID)
        .developer_name("Canonical")
        .version(env!("MYNA_VERSION"))
        .website("https://github.com/canonical/myna")
        .copyright("© 2025-2026 Canonical Ltd.")
        .license_type(gtk::License::Agpl30)
        // Translators: your name, one translator per line.
        .translator_credits(gettextrs::gettext("translator-credits"))
        .build();
    dialog.present(application.active_window().as_ref());
}

/// Read the machine once, then open either the onboarding wizard or the
/// settings window. The read is the same two snapd reads a startup refresh
/// already budgets for (`/v2/snaps`, `/v2/connections`), and the wizard is
/// handed the result rather than repeating it.
fn build_window(application: &adw::Application) {
    ui::register_resources();
    if let Some(window) = application.active_window() {
        window.present();
        return;
    }

    gtk::Window::set_default_icon_name(APP_ID);
    myna_control::ports::locate_history(myna_control::adapters::snap::store::history_path());
    myna_control::ports::locate_store(myna_control::adapters::snap::store::keyfile_path());
    let application = application.clone();
    // Nothing is on screen while the machine is read, and a GApplication with
    // no window and no held use count quits the moment `activate` returns.
    let hold = application.hold();
    glib::spawn_future_local(async move {
        let runner: std::sync::Arc<dyn myna_control::command::CommandRunner> =
            std::sync::Arc::new(myna_control::command::GioCommandRunner);
        let snapd =
            std::sync::Arc::new(myna_control::adapters::snapd_client::UnixSocketSnapdClient::new());
        let repository: Rc<dyn myna_control::ports::BackendRepository> = Rc::new(
            myna_control::adapters::snap_backend::SnapBackendRepository::new(
                std::sync::Arc::clone(&runner),
                snapd,
            ),
        );
        let configurator: Rc<dyn myna_control::ports::SystemConfigurator> = Rc::new(
            myna_control::adapters::system_configurator::PkexecSystemConfigurator::new(runner),
        );
        let desktop = crate::platform::Platform::current().components();
        let components = crate::onboarding_ui::assess_machine(
            repository.as_ref(),
            configurator.as_ref(),
            desktop.as_ref(),
        )
        .await;
        if needs_onboarding(&components) {
            crate::onboarding_ui::OnboardingUi::present_with_ports(
                &application,
                components,
                repository,
                configurator,
                desktop,
                open_client_settings(),
                || {
                    myna_core::locale::preferred_languages(
                        &myna_settings::locale::SystemLocale::default(),
                    )
                },
                crate::onboarding_ui::Opener::FirstRun,
            );
        } else {
            build_settings_window(
                &application,
                myna_control::onboarding::Waiting::of(&components),
            );
        }
        drop(hold);
    });
}

fn open_client_settings() -> Option<Rc<dyn ClientSettings>> {
    GioClientSettings::open().ok().map(|settings| {
        let settings: Rc<dyn ClientSettings> = Rc::new(settings);
        settings
    })
}

/// The settings window; `waiting` says what a log out would still finish.
pub(crate) fn build_settings_window(
    application: &adw::Application,
    waiting: Option<myna_control::onboarding::Waiting>,
) {
    let window = ui::MainWindow::new(application);
    show_waiting(&window, waiting);
    let general_nav = window.general_nav();
    // The model's settings: a page pushed over the Dictation tab from a
    // setup's model, holding the shown backend's page.
    let backend_slot = adw::Bin::new();
    let model_page =
        crate::processing_ui::subpage(&gettextrs::gettext("Model Settings"), &backend_slot);
    let diagnostics_nav = window.diagnostics_nav();
    let overlay = window.overlay();

    general_nav.replace(&[status_page(
        &gettextrs::gettext("Loading Myna Settings"),
        &gettextrs::gettext("Reading the installed settings schema…"),
        "content-loading-symbolic",
    )]);
    backend_slot.set_child(Some(&status_page(
        &gettextrs::gettext("Model"),
        &gettextrs::gettext("Model details appear once Myna finds your models."),
        "content-loading-symbolic",
    )));
    let diagnostics_page = status_page(
        &gettextrs::gettext("About and Diagnostics"),
        &gettextrs::gettext("Diagnostics appear once Myna finds your models."),
        "dialog-information-symbolic",
    );
    diagnostics_nav.replace(std::slice::from_ref(&diagnostics_page));
    install_appearance_policy(window.upcast_ref());
    window.present();
    let transcribe_store = GioClientSettings::open()
        .ok()
        .map(|settings| settings.gio().clone());
    crate::transcribe_ui::install(window.upcast_ref(), &overlay, transcribe_store);

    glib::idle_add_local_once(glib::clone!(
        #[weak]
        window,
        #[weak]
        backend_slot,
        #[strong]
        model_page,
        #[strong]
        diagnostics_page,
        move || {
            populate_settings_window(&window, &backend_slot, &model_page, diagnostics_page);
        }
    ));
}

fn populate_settings_window(
    window: &ui::MainWindow,
    backend_slot: &adw::Bin,
    model_page: &adw::NavigationPage,
    diagnostics_page: adw::NavigationPage,
) {
    let general_nav = window.general_nav();
    let diagnostics_nav = window.diagnostics_nav();
    let view_stack = window.view_stack();
    let overlay = window.overlay();

    let (myna_page, general_settings) = match GioClientSettings::open() {
        Ok(settings) => {
            let writer = PersistenceWriter::spawn(GioClientSettings::open);
            let settings: Rc<dyn ClientSettings> = Rc::new(settings);
            let controller = MynaSettingsController::load(settings);
            let spoken_language = crate::backend_ui::spoken_language_group();
            let page = build_myna_page(Rc::clone(&controller), writer, &overlay, &spoken_language);
            let general = crate::backend_ui::GeneralSettings {
                spoken_language,
                controller,
            };
            (page, Some(general))
        }
        Err(error) => (error_page(&error.to_string()), None),
    };
    general_nav.replace(std::slice::from_ref(&myna_page));

    let snapd_client =
        std::sync::Arc::new(myna_control::adapters::snapd_client::UnixSocketSnapdClient::new());
    let snapd_observer: std::sync::Arc<dyn myna_control::ports::SnapdObserver> =
        std::sync::Arc::<myna_control::adapters::snapd_client::UnixSocketSnapdClient>::clone(
            &snapd_client,
        );
    let runner: std::sync::Arc<dyn myna_control::command::CommandRunner> =
        std::sync::Arc::new(myna_control::command::GioCommandRunner);
    let configurator: Rc<dyn myna_control::ports::SystemConfigurator> = Rc::new(
        myna_control::adapters::system_configurator::PkexecSystemConfigurator::new(
            std::sync::Arc::clone(&runner),
        ),
    );

    let general = myna_page.clone().downcast::<ui::MynaPage>().ok();
    let processing = general.as_ref().and_then(|general| {
        wire_processing_ui(window, general, model_page, &snapd_observer, &configurator)
    });

    let ui = wire_backend_ui(
        window,
        &view_stack,
        backend_slot,
        &diagnostics_nav,
        &overlay,
        general_settings,
        diagnostics_page,
        runner,
        snapd_client,
        snapd_observer,
        configurator,
    );
    wire_model_page_and_shutdown(window, model_page, &ui, processing);
}

fn wire_processing_ui(
    window: &ui::MainWindow,
    general: &ui::MynaPage,
    model_page: &adw::NavigationPage,
    snapd_observer: &std::sync::Arc<dyn myna_control::ports::SnapdObserver>,
    configurator: &Rc<dyn myna_control::ports::SystemConfigurator>,
) -> Option<Rc<crate::processing_ui::ProcessingUi>> {
    let settings = GioClientSettings::open().ok()?;
    let general_nav = window.general_nav();
    let overlay = window.overlay();
    let processing = crate::processing_ui::ProcessingUi::install(
        &general_nav,
        &general.preferences_page(),
        &overlay,
        settings.gio().clone(),
    );
    processing.set_ports(
        std::sync::Arc::clone(snapd_observer),
        Rc::clone(configurator),
    );
    crate::past_dictations_ui::install(&processing, &general.preferences_page());
    crate::kind_tabs::install(
        &processing,
        &window.captions_nav(),
        myna_graphs::graphs::Kind::Captions,
    );
    crate::kind_tabs::install(
        &processing,
        &window.transcribe_nav(),
        myna_graphs::graphs::Kind::File,
    );
    // Holds the page: nothing else does while it is not pushed.
    // It opens over the setup that asked, on that setup's tab.
    let (home, page) = (general_nav.downgrade(), model_page.clone());
    processing.set_open_model(move |title, from| {
        let Some(home) = home.upgrade() else {
            return;
        };
        let nav = from
            .ancestor(adw::NavigationView::static_type())
            .and_downcast::<adw::NavigationView>()
            .unwrap_or(home);
        page.set_title(title);
        let held = page
            .ancestor(adw::NavigationView::static_type())
            .and_downcast::<adw::NavigationView>();
        match held {
            Some(held) if held == nav => {
                nav.pop_to_page(&page);
                return;
            }
            Some(held) => {
                held.pop_to_page(&page);
                held.pop();
            }
            None => {}
        }
        nav.push(&page);
    });
    let weak = Rc::downgrade(&processing);
    window.connect_is_active_notify(move |window| {
        if let Some(processing) = weak.upgrade().filter(|_| window.is_active()) {
            processing.rediscover();
        }
    });
    Some(processing)
}

#[expect(
    clippy::too_many_arguments,
    reason = "composition-root helper wiring widgets and concrete ports into BackendUi"
)]
fn wire_backend_ui(
    window: &ui::MainWindow,
    view_stack: &adw::ViewStack,
    backend_slot: &adw::Bin,
    diagnostics_nav: &adw::NavigationView,
    overlay: &adw::ToastOverlay,
    general_settings: Option<crate::backend_ui::GeneralSettings>,
    diagnostics_page: adw::NavigationPage,
    runner: std::sync::Arc<dyn myna_control::command::CommandRunner>,
    snapd_client: std::sync::Arc<myna_control::adapters::snapd_client::UnixSocketSnapdClient>,
    snapd_observer: std::sync::Arc<dyn myna_control::ports::SnapdObserver>,
    configurator: Rc<dyn myna_control::ports::SystemConfigurator>,
) -> Rc<crate::backend_ui::BackendUi> {
    let store = GioClientSettings::open()
        .ok()
        .map(|settings| settings.gio().clone());
    let backend_window: Rc<std::cell::OnceCell<std::rc::Weak<crate::backend_ui::BackendUi>>> =
        Rc::default();
    let repository: Rc<dyn myna_control::ports::BackendRepository> = Rc::new(
        myna_control::adapters::snap_backend::SnapBackendRepository::new(runner, snapd_client)
            .preferring({
                let backend_window = Rc::clone(&backend_window);
                move || backend_window.get()?.upgrade()?.myna_model()
            }),
    );
    let ui = crate::backend_ui::BackendUi::install_with_ports(
        repository,
        configurator,
        view_stack,
        backend_slot,
        diagnostics_nav,
        overlay,
        general_settings,
        diagnostics_page,
    );
    ui.set_host_ports(store, snapd_observer, Rc::new(open_client_settings));
    drop(backend_window.set(Rc::downgrade(&ui)));
    ui.read_preferred_languages(|| {
        myna_core::locale::preferred_languages(&myna_settings::locale::SystemLocale::default())
    });
    ui.install_window_actions(window);
    ui
}

fn wire_model_page_and_shutdown(
    window: &ui::MainWindow,
    model_page: &adw::NavigationPage,
    ui: &Rc<crate::backend_ui::BackendUi>,
    processing: Option<Rc<crate::processing_ui::ProcessingUi>>,
) {
    model_page.connect_shown({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.set_backend_shown(true);
            }
        }
    });
    model_page.connect_hidden({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.set_backend_shown(false);
            }
        }
    });
    if let Some(processing) = &processing {
        let hub = Rc::downgrade(ui);
        processing.set_model_hub(hub);
        ui.on_models_changed({
            let processing = Rc::downgrade(processing);
            move || {
                if let Some(processing) = processing.upgrade() {
                    processing.models_changed();
                }
            }
        });
    }
    let ui = Rc::clone(ui);
    window.connect_close_request(move |_| {
        ui.shutdown();
        // The tab lives as long as the window.
        let _ = &processing;
        glib::Propagation::Proceed
    });
}

/// The banner that asks for a log out while something waits for it.
fn show_waiting(window: &ui::MainWindow, waiting: Option<myna_control::onboarding::Waiting>) {
    let banner = window.relogin_banner();
    if let Some(waiting) = waiting {
        banner.set_title(&waiting.headline());
        banner.set_revealed(true);
    }
    let log_out = gio::SimpleAction::new("log-out", None);
    log_out.connect_activate({
        let overlay = window.overlay();
        move |_, _| crate::onboarding_ui::log_out(&overlay)
    });
    window.add_action(&log_out);
}

fn current_appearance_policy() -> AppearancePolicy {
    let readings = crate::platform::Platform::current().appearance().read();
    appearance_policy(!readings.reduced_motion, readings.high_contrast)
}

fn apply_appearance_policy(window: &gtk::Widget) {
    let policy = current_appearance_policy();
    adw::StyleManager::default()
        .set_color_scheme(crate::platform::Platform::current().color_scheme());
    if policy.reduced_motion {
        window.add_css_class("reduced-motion");
    } else {
        window.remove_css_class("reduced-motion");
    }
    if policy.high_contrast {
        window.add_css_class("high-contrast");
    } else {
        window.remove_css_class("high-contrast");
    }
}

pub(crate) fn install_appearance_policy(window: &gtk::Widget) {
    let provider = gtk::CssProvider::new();
    provider.load_from_resource("/com/canonical/Myna/Config/ui/appearance.css");
    let display = WidgetExt::display(window);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    if gtk::check_version(4, 16, 0).is_none() {
        let modern = gtk::CssProvider::new();
        modern.load_from_resource("/com/canonical/Myna/Config/ui/appearance-gtk416.css");
        gtk::style_context_add_provider_for_display(
            &display,
            &modern,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
    }
    // The application id's resource path covers this only under that id, and
    // the probes run under others.
    let icons = gtk::IconTheme::for_display(&display);
    if !icons
        .resource_path()
        .iter()
        .any(|path| path == ICON_RESOURCES)
    {
        icons.add_resource_path(ICON_RESOURCES);
    }
    apply_appearance_policy(window);
    let subscription = crate::platform::Platform::current()
        .appearance()
        .watch(Box::new(glib::clone!(
            #[weak]
            window,
            move |_| apply_appearance_policy(&window)
        )));
    let subscription = RefCell::new(Some(subscription));
    window.connect_destroy(move |_| drop(subscription.borrow_mut().take()));
}

pub(super) fn status_page(title: &str, description: &str, icon: &str) -> adw::NavigationPage {
    let page = ui::StatusPage::new();
    page.set_status(title, description, icon);
    page.upcast()
}

/// The page in place of settings that could not load: a plain sentence, the
/// raw error under Details and in the log.
pub(super) fn error_page(detail: &str) -> adw::NavigationPage {
    glib::g_warning!(crate::LOG_DOMAIN, "settings unavailable: {detail}");
    let page = ui::StatusPage::new();
    page.set_status(
        &gettextrs::gettext("Myna Settings Unavailable"),
        &gettextrs::gettext("Myna Settings could not start."),
        "dialog-error-symbolic",
    );
    page.set_details(detail);
    page.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::on_gtk_thread;
    use myna_control::onboarding::Waiting;

    #[test]
    fn the_log_out_banner_reads_the_short_headline_not_the_whole_sentence() {
        on_gtk_thread(|| {
            ui::register_resources();
            let app = adw::Application::builder()
                .application_id("com.canonical.Myna.ConfigBannerTest")
                .build();
            let window = ui::MainWindow::new(&app);
            let waiting = Waiting {
                typing: false,
                indicator: true,
            };
            show_waiting(&window, Some(waiting));
            let banner = window.relogin_banner();
            assert!(banner.is_revealed());
            assert_eq!(banner.title(), waiting.headline());
            assert_ne!(banner.title(), waiting.sentence());
        });
    }
}
