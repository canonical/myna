//! Diagnostics tab rendering, focus restoration, and issue reporting.

use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::ui;
use myna_control::backend_controller::{BackendPage, ConnectionKind};
use myna_control::diagnostics::{
    self, BackendDiagnostic, DesktopDiagnostics, DiagnosticConnection, DiagnosticInput,
    OnboardingState, present_diagnostics,
};
use myna_control::domain::{ActiveBackendState, ConnectionSnapshot, ServiceState};
use myna_control::markup::escape_markup;
use myna_control::ports::RuntimeObserver;
use myna_control::runtime::ComponentBuild;

use super::{BackendUi, host_facts};

/// Indents each line's wrapped continuation to `columns[line]` characters of
/// the view's monospace font, so a long value wraps under itself.
fn hang_continuations(view: &gtk::TextView, columns: &[usize]) {
    let buffer = view.buffer();
    let table = buffer.tag_table();
    for (line, &column) in columns.iter().enumerate() {
        if column == 0 {
            continue;
        }
        let name = format!("hang-{column}");
        let tag = table.lookup(&name).unwrap_or_else(|| {
            let width = view
                .create_pango_layout(Some(&" ".repeat(column)))
                .pixel_size()
                .0;
            // Pango's negative indent keeps the first line at the margin
            // and moves the others in by its size.
            let tag = gtk::TextTag::builder()
                .name(name.as_str())
                .indent(-width)
                .build();
            table.add(&tag);
            tag
        });
        let Ok(line) = i32::try_from(line) else {
            break;
        };
        let (Some(start), Some(mut end)) = (buffer.iter_at_line(line), buffer.iter_at_line(line))
        else {
            continue;
        };
        end.forward_to_line_end();
        buffer.apply_tag(&tag, &start, &end);
    }
}

impl BackendUi {
    /// Shows what the backends have answered. The page and its report view
    /// stay the same widgets, so a keyboard user's focus and its ring are
    /// not lost to an answer arriving.
    pub(super) fn rebuild_diagnostics_page(self: &Rc<Self>) {
        let current = self
            .diagnostics_page
            .borrow()
            .as_ref()
            .and_then(|page| page.clone().downcast::<ui::DiagnosticsPage>().ok());
        let Some(widget) = current else {
            let page = self.build_diagnostics_page();
            *self.diagnostics_page.borrow_mut() = Some(page.clone());
            self.diagnostics_nav.replace(&[page]);
            return;
        };
        // The window's focus widget, not `has_focus`, which is false while the
        // window is not the active one (a headless Wayland session never
        // activates it) though the button is where the keyboard will land.
        let refresh_was_focused = widget
            .root()
            .and_then(|root| root.focus())
            .is_some_and(|focus| focus == widget.refresh_button().upcast::<gtk::Widget>());
        self.fill_diagnostics_page(&widget);
        // A refresh that cannot be pressed while the machine is read hands
        // the focus to the next control rather than losing it.
        if refresh_was_focused && !widget.refresh_button().is_sensitive() {
            widget.copy_button().grab_focus();
        }
    }

    /// Opens a new GitHub issue with the diagnostics already in it, so the
    /// user only has to say what went wrong. A report too long for the URL
    /// goes through the clipboard whole, never shortened.
    /// The Diagnostics report as it stands now: the host and every backend
    /// read afresh, since the user may never have opened Diagnostics, whose
    /// tab is otherwise the only reader of the backends.
    async fn report_text(self: &Rc<Self>) -> String {
        myna_control::text_models::scan();
        let snapd = self.snapd.borrow().clone();
        if let Ok(host) = gio::spawn_blocking(move || host_facts(snapd)).await {
            *self.host.borrow_mut() = Some(host);
        }
        if let Some(repository) = self.controller.repository().cloned() {
            for page in self.controller.pages() {
                let snap = page.identity().provider();
                let Some(request) = self.controller.begin_snapshot(snap) else {
                    continue;
                };
                let token = request.token();
                let snapshot = repository
                    .read_snapshot(page.identity(), token.clone())
                    .await;
                if !token.is_cancelled() {
                    self.controller.complete_snapshot(request, snapshot);
                }
            }
        }
        present_diagnostics(self.diagnostic_input()).copy_text()
    }

    pub(super) fn report_issue(self: &Rc<Self>, window: &ui::MainWindow) {
        let ui = Rc::downgrade(self);
        let window = window.downgrade();
        glib::spawn_future_local(async move {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let text = ui.report_text().await;
            let Some(window) = window.upgrade() else {
                return;
            };
            let url = diagnostics::issue_url(&text).unwrap_or_else(|| {
                window.clipboard().set_text(&text);
                ui.overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                    "Diagnostics copied. Paste them into the issue.",
                )));
                diagnostics::issue_paste_url()
            });
            let overlay = ui.overlay.clone();
            gtk::UriLauncher::new(&url).launch(
                Some(&window),
                gio::Cancellable::NONE,
                move |result| {
                    if result.is_err() {
                        overlay.add_toast(ui::error_toast(&gettextrs::gettext(
                            "Could not open the web browser",
                        )));
                    }
                },
            );
        });
    }

    /// What Diagnostics reports, from what discovery last found.
    fn diagnostic_input(&self) -> DiagnosticInput {
        let pages = self.controller.pages();
        let in_use = dictation_snap(&self.controller.connection_snapshot());
        let discovery_error = self.controller.last_discovery_error();
        let installed = self.installed_components.borrow().clone();
        let host = self.host.borrow().clone();
        let observer = self.snapd.borrow().clone();
        let (system, machine, daemon, daemon_report, desktop, uses, feeding) = match host {
            Some(host) => (
                Some(myna_control::machine::SystemFacts {
                    languages: self
                        .preferred_languages
                        .borrow()
                        .clone()
                        .unwrap_or_default(),
                    ..host.system
                }),
                Some(host.machine),
                host.daemon,
                host.daemon_report,
                host.desktop,
                host.uses,
                host.feeding,
            ),
            None => (
                None,
                None,
                None,
                None,
                DesktopDiagnostics::default(),
                diagnostics::Uses::default(),
                None,
            ),
        };
        let daemon_report = match &*self.features.borrow() {
            super::LiveFeatures::Followed(features) => Some(myna_control::machine::DaemonReport {
                features: features.clone(),
                ..daemon_report.unwrap_or_default()
            }),
            super::LiveFeatures::Unfollowed => daemon_report,
        };
        DiagnosticInput {
            inventory_complete: self.inventory_complete.get(),
            system,
            machine,
            daemon,
            daemon_report,
            extension: desktop.extension,
            desktop: desktop.components,
            performance: self.performance.borrow().clone(),
            backends: pages
                .iter()
                .map(|page| {
                    backend_diagnostic_from(
                        page,
                        &installed,
                        observer.as_deref(),
                        in_use.as_deref(),
                    )
                })
                .collect(),
            problems: self
                .inventory_failure
                .borrow()
                .iter()
                .cloned()
                .chain(discovery_error.as_ref().map(problem_from_surface_error))
                .collect(),
            installed,
            runtime: Some(self.runtime.kind()),
            update_channel: self.runtime.update_channel(),
            version_skew: self.runtime.capabilities().has_version_skew,
            uses,
            feeding,
        }
    }

    pub(super) fn build_diagnostics_page(self: &Rc<Self>) -> adw::NavigationPage {
        let widget = ui::DiagnosticsPage::new();
        widget.refresh_button().connect_clicked({
            let ui = Rc::downgrade(self);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.on_diagnostics_requested();
                }
            }
        });
        let report_view = widget.report_view();
        widget.copy_button().connect_clicked({
            let overlay = self.overlay.clone();
            move |button| {
                let buffer = report_view.buffer();
                let (start, end) = buffer.bounds();
                button
                    .display()
                    .clipboard()
                    .set_text(&buffer.text(&start, &end, false));
                overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                    "Diagnostics copied to clipboard",
                )));
            }
        });
        self.fill_diagnostics_page(&widget);
        widget.upcast()
    }

    /// Puts what is known now on the page, in the widgets it already has.
    fn fill_diagnostics_page(self: &Rc<Self>, widget: &ui::DiagnosticsPage) {
        let report = present_diagnostics(self.diagnostic_input());
        widget
            .refresh_button()
            .set_sensitive(!self.controller.discovery_loading());

        // Warnings first: the page exists to say why dictation is slow.
        widget.set_warnings(report.warnings().iter().map(|warning| {
            let row = adw::ActionRow::builder()
                .title(escape_markup(&warning.cause))
                .subtitle(escape_markup(&warning.remedy))
                .build();
            let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
            icon.add_css_class("warning");
            row.add_prefix(&icon);
            row
        }));

        let report_view = widget.report_view();
        report_view.buffer().set_text(&report.copy_text());
        hang_continuations(&report_view, report.continuation_columns());

        // What is missing installs from the wizard, never from a terminal.
        let missing = match report.onboarding() {
            OnboardingState::NoMyna => Some(gettextrs::gettext("Dictation is not installed")),
            OnboardingState::NoBackend => Some(gettextrs::gettext("No model installed")),
            OnboardingState::NoInputMethod => Some(gettextrs::gettext("No input method set up")),
            OnboardingState::NoModelConnected
            | OnboardingState::Ready
            | OnboardingState::Unavailable => None,
        };
        let setup_group = widget.setup_group();
        setup_group.set_visible(missing.is_some());
        if let Some(title) = missing {
            setup_group.set_title(&title);
        }
    }

    pub(super) fn on_diagnostics_page_shown(self: &Rc<Self>) {
        // Selecting Diagnostics performs an on-demand refresh.
        self.on_diagnostics_requested();
    }
}

pub(super) fn service_state_label(state: &ServiceState) -> String {
    match state {
        ServiceState::Active => gettextrs::gettext("Active"),
        ServiceState::Inactive => gettextrs::gettext("Inactive"),
        ServiceState::Failed => gettextrs::gettext("Failed"),
        ServiceState::Unknown(value) => {
            format!("{} ({value})", gettextrs::gettext("Unknown"))
        }
    }
}

/// The snap of the model dictation uses, when one is known.
fn dictation_snap(snapshot: &ConnectionSnapshot) -> Option<String> {
    match snapshot.active_state() {
        ActiveBackendState::Connected(backend) => Some(backend.provider().to_owned()),
        ActiveBackendState::Disconnected | ActiveBackendState::MultiplyConnected(_) => None,
    }
}

fn backend_diagnostic_from(
    page: &BackendPage,
    installed: &[ComponentBuild],
    observer: Option<&dyn RuntimeObserver>,
    in_use: Option<&str>,
) -> BackendDiagnostic {
    let provider = page.identity().provider().to_owned();
    let short = page.short_status();
    let snapshot = page.snapshot();
    let build = installed
        .iter()
        .find(|component| component.name == provider)
        .cloned()
        .unwrap_or_default();
    BackendDiagnostic {
        build,
        memory: observer.and_then(|observer| observer.provider_process(&provider)),
        provider,
        connection: match page.connection() {
            ConnectionKind::Connected => DiagnosticConnection::Connected,
            ConnectionKind::Disconnected => DiagnosticConnection::NotConnected,
        },
        used_for_dictation: in_use == Some(page.identity().provider()),
        engine: short.active_engine.clone(),
        model: short.active_model.clone(),
        services: snapshot
            .map(|snapshot| {
                snapshot
                    .status()
                    .map(|status| {
                        status
                            .services()
                            .iter()
                            .map(|service| {
                                format!(
                                    "{}: {}",
                                    service.name(),
                                    service_state_label(service.state())
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default(),
        problems: page
            .errors()
            .iter()
            .map(problem_from_surface_error)
            .chain(
                snapshot
                    .and_then(|snapshot| snapshot.status())
                    .into_iter()
                    .flat_map(myna_control::domain::BackendStatus::notices)
                    .map(String::as_str)
                    .map(diagnostics::redact_text),
            )
            .collect(),
    }
}

/// One sentence naming the surface and what it said. Deliberately not the
/// command line: the report is pasted into bug reports.
pub(super) fn problem_from_surface_error(
    error: &myna_control::domain::BackendSurfaceError,
) -> String {
    format!(
        "{}: {}",
        diagnostic_surface_label(error.surface()),
        diagnostics::redact_text(error.message())
    )
}

pub(super) fn diagnostic_surface_label(surface: myna_control::domain::BackendSurface) -> String {
    use myna_control::domain::BackendSurface;
    match surface {
        BackendSurface::Inventory => gettextrs::gettext("Installed snaps"),
        BackendSurface::Connections => gettextrs::gettext("Model connections"),
        BackendSurface::ModelctlApp => gettextrs::gettext("Model control command"),
        BackendSurface::ModelctlConfig => gettextrs::gettext("Model settings"),
        BackendSurface::Status => gettextrs::gettext("Model status"),
        BackendSurface::Models => gettextrs::gettext("Available models"),
        BackendSurface::Engines => gettextrs::gettext("Available engines"),
    }
}

pub(super) fn refresh_control_state(loading: bool, applying: bool) -> (bool, String) {
    if applying {
        (false, gettextrs::gettext("Applying changes…"))
    } else if loading {
        (false, gettextrs::gettext("Refreshing…"))
    } else {
        (true, gettextrs::gettext("Refresh"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::super::*;
    use super::*;
    use myna_control::diagnostics::{DiagnosticInput, present_diagnostics};
    use myna_control::domain::BackendIdentity;
    #[test]
    fn the_report_reads_every_connected_model_as_connected() {
        let names = ["myna-nemotron", "myna-parakeet", "myna-whisper"];
        let models: Vec<BackendIdentity> = names
            .iter()
            .map(|name| BackendIdentity::new(*name, "provider"))
            .collect();
        let controller = BackendController::detached();
        let request = controller.begin_discovery();
        let snapshot = ConnectionSnapshot::new(
            models.clone(),
            ActiveBackendState::MultiplyConnected(models),
        )
        .prefer(Some("myna-parakeet"));
        controller.complete_discovery(request, Ok(snapshot));
        let in_use = dictation_snap(&controller.connection_snapshot());

        let backends = controller
            .pages()
            .iter()
            .map(|page| backend_diagnostic_from(page, &[], None, in_use.as_deref()))
            .collect();
        let report = present_diagnostics(DiagnosticInput {
            backends,
            ..DiagnosticInput::default()
        });
        let text = report.copy_text();
        assert_eq!(text.matches(" - Connected\n").count(), 2, "{text}");
        assert!(
            text.contains("myna-parakeet - Connected, used for dictation\n"),
            "{text}"
        );
        assert_eq!(text.matches("used for dictation").count(), 1, "{text}");
        assert!(!text.contains("Not connected"), "{text}");
    }

    /// The daemon's features go away and come back with it: the page's
    /// buttons stay where they are for a press begun on one.
    #[test]
    fn a_daemon_bounce_leaves_the_diagnostics_buttons_in_place() {
        on_gtk_thread(|| {
            use crate::processing_ui::ModelHub;
            use myna_graphs::features::Features;

            let TestUi { ui, .. } = test_ui(BackendController::detached());
            ui.inventory_complete.set(true);
            let features = || {
                Some(Features {
                    speech: Vec::new(),
                    diarization: true,
                    default_speech: None,
                })
            };
            ui.set_features(features());
            ui.rebuild_diagnostics_page();
            let page = ui.diagnostics_page.borrow().as_ref().unwrap().clone();
            let gone = crate::bounce_audit::unrealized_during(page.upcast_ref(), || {
                ui.set_features(None);
                ui.set_features(features());
            });
            assert!(gone.is_empty(), "{gone:#?}");
        });
    }

    #[test]
    fn refresh_control_is_pending_and_disabled_while_loading() {
        assert_eq!(
            refresh_control_state(true, false),
            (false, gettextrs::gettext("Refreshing…"))
        );
        assert_eq!(
            refresh_control_state(false, false),
            (true, gettextrs::gettext("Refresh"))
        );
        assert_eq!(
            refresh_control_state(false, true),
            (false, gettextrs::gettext("Applying changes…"))
        );
    }

    #[test]
    fn diagnostics_updates_when_features_arrive_after_discovery() {
        on_gtk_thread(|| {
            use crate::processing_ui::ModelHub;
            use myna_graphs::features::Features;

            let TestUi { ui, .. } = test_ui(BackendController::detached());
            ui.inventory_complete.set(true);
            ui.rebuild_diagnostics_page();
            let text = || {
                let page = ui.diagnostics_page.borrow().as_ref().unwrap().clone();
                let page = page.downcast::<ui::DiagnosticsPage>().unwrap();
                let buffer = page.report_view().buffer();
                buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .to_string()
            };
            assert!(!text().contains("Speaker identification"));

            ui.set_features(Some(Features {
                speech: Vec::new(),
                diarization: true,
                default_speech: None,
            }));
            assert!(text().contains("Speaker identification"), "{}", text());
            assert!(
                ui.diagnostic_input()
                    .daemon_report
                    .unwrap()
                    .features
                    .unwrap()
                    .diarization
            );

            ui.set_features(None);
            assert!(!text().contains("Speaker identification"));
        });
    }

    #[test]
    fn switching_to_the_diagnostics_tab_triggers_a_refresh() {
        on_gtk_thread(|| {
            let TestUi { ui, view_stack } = test_ui(BackendController::detached());
            assert!(ui.last_diagnostics_refresh.get().is_none());
            view_stack.set_visible_child_name("diagnostics");
            assert!(ui.last_diagnostics_refresh.get().is_some());
        });
    }

    /// The model slots snapd lists, and the ones `myna:backend` is connected to.

    #[test]
    fn a_surface_failure_becomes_one_sentence_with_no_command_line() {
        let error = myna_control::domain::BackendSurfaceError::new(
            myna_control::domain::BackendSurface::Connections,
            "snap connections failed",
            "permission denied",
        );

        let problem = problem_from_surface_error(&error);
        assert_eq!(problem, "Model connections: snap connections failed");
    }

    #[test]
    fn a_report_reads_the_backends_it_describes() {
        on_gtk_thread(|| {
            let (ui, _repository, _window) = refocusable_ui();
            assert!(
                ui.controller
                    .page("myna-parakeet")
                    .is_some_and(|page| page.snapshot().is_none()),
                "precondition: nothing has read the backend yet"
            );

            let text = glib::MainContext::default().block_on(ui.report_text());

            let engine = text
                .lines()
                .find_map(|line| line.trim().strip_prefix("Engine"))
                .map(str::trim);
            assert_eq!(engine, Some("cpu"), "{text}");
        });
    }

    #[test]
    fn a_long_line_hangs_under_itself_by_its_column() {
        on_gtk_thread(|| {
            let view = gtk::TextView::new();
            view.buffer().set_text("first\nsecond\nthird");
            hang_continuations(&view, &[0, 4, 0]);
            let buffer = view.buffer();
            let tags_at = |line| {
                buffer
                    .iter_at_line(line)
                    .expect("line")
                    .tags()
                    .iter()
                    .filter_map(TextTagExt::name)
                    .map(String::from)
                    .collect::<Vec<_>>()
            };
            assert_eq!(tags_at(0), Vec::<String>::new());
            assert_eq!(tags_at(1), ["hang-4"]);
            assert_eq!(tags_at(2), Vec::<String>::new());
            let tag = buffer.tag_table().lookup("hang-4").expect("the hang tag");
            assert!(tag.indent() < 0, "the first line stays at the margin");
        });
    }

    #[test]
    fn a_rebuilt_diagnostics_page_keeps_the_focus_where_it_was() {
        on_gtk_thread(|| {
            let (ui, _repository, _window) = refocusable_ui();
            let page = |ui: &Rc<BackendUi>| {
                ui.diagnostics_page
                    .borrow()
                    .as_ref()
                    .and_then(|page| page.clone().downcast::<ui::DiagnosticsPage>().ok())
                    .expect("the diagnostics page")
            };
            let stack = ui
                .diagnostics_nav
                .ancestor(adw::ViewStack::static_type())
                .and_downcast::<adw::ViewStack>()
                .expect("the stack that holds Diagnostics");
            ui.overlay.set_child(Some(&stack));
            stack.set_visible_child_name("diagnostics");
            settle(|| page(&ui).copy_button().is_mapped());
            let focused = |ui: &Rc<BackendUi>| {
                let window = ui
                    .overlay
                    .root()
                    .and_downcast::<gtk::Window>()
                    .expect("window");
                GtkWindowExt::focus(&window)
            };
            page(&ui).copy_button().grab_focus();
            assert_eq!(focused(&ui), Some(page(&ui).copy_button().upcast()));
            ui.rebuild_diagnostics_page();
            assert_eq!(focused(&ui), Some(page(&ui).copy_button().upcast()));
            page(&ui).report_view().grab_focus();
            let before = (page(&ui), page(&ui).report_view());
            ui.rebuild_diagnostics_page();
            assert_eq!(focused(&ui), Some(page(&ui).report_view().upcast()));
            assert!(
                page(&ui) == before.0 && page(&ui).report_view() == before.1,
                "a rebuild replaced the widgets under the focus"
            );
            ui.rebuild_diagnostics_page();
            settle(|| page(&ui).refresh_button().is_sensitive());
            page(&ui).refresh_button().grab_focus();
            ui.rebuild_diagnostics_page();
            assert_eq!(focused(&ui), Some(page(&ui).refresh_button().upcast()));
            // A refresh that cannot be pressed while the machine is read
            // hands the focus to the next control rather than losing it.
            ui.controller.begin_discovery();
            ui.rebuild_diagnostics_page();
            assert!(!page(&ui).refresh_button().is_sensitive());
            assert_eq!(focused(&ui), Some(page(&ui).copy_button().upcast()));
        });
    }

    #[test]
    fn a_backend_answer_updates_the_report_under_the_focus() {
        on_gtk_thread(|| {
            let (ui, _repository, _window) = refocusable_ui();
            let page = || {
                ui.diagnostics_page
                    .borrow()
                    .as_ref()
                    .and_then(|page| page.clone().downcast::<ui::DiagnosticsPage>().ok())
                    .expect("the diagnostics page")
            };
            let stack = ui
                .diagnostics_nav
                .ancestor(adw::ViewStack::static_type())
                .and_downcast::<adw::ViewStack>()
                .expect("the stack that holds Diagnostics");
            ui.overlay.set_child(Some(&stack));
            stack.set_visible_child_name("diagnostics");
            settle(|| page().report_view().is_mapped());
            let window = ui
                .overlay
                .root()
                .and_downcast::<gtk::Window>()
                .expect("window");
            let (shown, view) = (page(), page().report_view());
            view.grab_focus();
            window.set_focus_visible(true);
            let text = |view: &gtk::TextView| {
                let buffer = view.buffer();
                let (start, end) = buffer.bounds();
                buffer.text(&start, &end, false).to_string()
            };
            let was = text(&view);

            ui.on_controller_event(&ControllerEvent::DiscoveryStarted);
            crate::processing_ui::ModelHub::set_features(
                &*ui,
                Some(myna_graphs::features::Features {
                    speech: Vec::new(),
                    diarization: true,
                    default_speech: None,
                }),
            );
            ui.on_controller_event(&ControllerEvent::DiscoveryChanged);

            assert!(page() == shown && page().report_view() == view);
            assert_eq!(
                GtkWindowExt::focus(&window),
                Some(view.clone().upcast()),
                "the answer took the focus from the report"
            );
            assert!(view.state_flags().contains(gtk::StateFlags::FOCUS_VISIBLE));
            assert_ne!(text(&view), was, "the report shows what the backends said");
        });
    }

    #[test]
    fn a_service_state_reads_as_its_name_and_an_unknown_one_shows_its_value() {
        assert_eq!(service_state_label(&ServiceState::Active), "Active");
        assert_eq!(service_state_label(&ServiceState::Inactive), "Inactive");
        assert_eq!(service_state_label(&ServiceState::Failed), "Failed");
        assert_eq!(
            service_state_label(&ServiceState::Unknown("reloading".into())),
            "Unknown (reloading)"
        );
    }

    #[test]
    fn a_backend_reports_the_build_of_its_own_snap_only() {
        let controller = BackendController::detached();
        let request = controller.begin_discovery();
        let models = vec![BackendIdentity::new("myna-parakeet", "provider")];
        controller.complete_discovery(
            request,
            Ok(ConnectionSnapshot::new(
                models.clone(),
                ActiveBackendState::Connected(models[0].clone()),
            )),
        );
        let build = |name: &str, version: &str| ComponentBuild {
            name: name.into(),
            version: version.into(),
            ..ComponentBuild::default()
        };
        let pages = controller.pages();
        let page = &pages[0];
        let provider = page.identity().provider().to_owned();
        let installed = [build("other", "1"), build(&provider, "2")];
        let report = backend_diagnostic_from(page, &installed, None, None);
        assert_eq!(report.build.version, "2");
        assert!(!report.used_for_dictation);
        let report = backend_diagnostic_from(page, &installed, None, Some(&provider));
        assert!(report.used_for_dictation);
    }
}
