use super::catalog::tests::{
    InstallMachine, PARAKEET_CONNECTED_EVERY_FAMILY_INSTALLED, PARAKEET_CONNECTED_FUNASR_INSTALLED,
    install_hint, model_titles, offer_states, offered, open_speech, pills, recommended_rows,
};
use super::*;
use crate::domain::BackendIdentity;
use crate::operation_gate::OperationKind;
use std::sync::Arc;

#[test]
fn setup_is_off_while_its_wizard_is_open() {
    let action = gio::SimpleAction::new("setup", None);
    let gate = SetupGate::new(action.clone());
    gate.set_wizard_open(true);
    assert!(!action.is_enabled(), "the wizard is open");
    gate.set_wizard_open(false);
    assert!(action.is_enabled());
}

pub(super) struct TestUi {
    pub(super) ui: Rc<BackendUi>,
    pub(super) view_stack: adw::ViewStack,
}

pub(super) fn test_ui(controller: Rc<BackendController>) -> TestUi {
    test_ui_with(controller)
}

pub(super) fn test_ui_with(controller: Rc<BackendController>) -> TestUi {
    test_ui_full(controller, Vec::new())
}

#[cfg(test)]
pub(super) fn test_ui_full(
    controller: Rc<BackendController>,
    follows_model: Vec<FollowsModel>,
) -> TestUi {
    test_ui_ports(
        controller,
        follows_model,
        Rc::new(
            crate::adapters::system_configurator::PkexecSystemConfigurator::new(Arc::new(
                crate::command::GioCommandRunner,
            )),
        ),
    )
}

pub(super) fn test_ui_ports(
    controller: Rc<BackendController>,
    follows_model: Vec<FollowsModel>,
    configurator: Rc<dyn SystemConfigurator>,
) -> TestUi {
    let view_stack = adw::ViewStack::new();
    let backend_slot = adw::Bin::new();
    let diagnostics_nav = adw::NavigationView::new();
    view_stack.add_named(&gtk::Label::new(None), Some("general"));
    view_stack.add_named(&backend_slot, Some("model-settings"));
    view_stack.add_named(&diagnostics_nav, Some("diagnostics"));
    let page = |title: &str| {
        adw::NavigationPage::builder()
            .title(title)
            .child(&gtk::Label::new(Some(title)))
            .build()
    };
    let operation_coordinator = OperationCoordinator::new();
    let ui = Rc::new_cyclic(|this| BackendUi {
        this: std::rc::Weak::clone(this),
        models_changed: RefCell::default(),
        preferred_languages: RefCell::new(None),
        controller,
        configurator,
        snapd: RefCell::default(),
        open_settings: RefCell::default(),
        view_stack: view_stack.clone(),
        backend_slot,
        diagnostics_nav,
        overlay: adw::ToastOverlay::new(),
        follows_model,
        client_settings: None,
        active_backend: ActiveBackendController::with_coordinator(
            ConnectionSnapshot::new(Vec::new(), ActiveBackendState::Disconnected),
            operation_coordinator.clone(),
        ),
        operation_coordinator,
        diagnostics_page: RefCell::new(Some(page("Diagnostics"))),
        backend_page: ui::BackendPage::new(),
        apply_state: RefCell::new(BTreeMap::new()),
        shown_state: RefCell::new(None),
        opened: RefCell::new(None),
        backend_tab_shown: std::cell::Cell::new(false),
        installed_snaps: RefCell::new(Vec::new()),
        version_banner: RefCell::default(),
        inventory_complete: std::cell::Cell::new(false),
        inventory_failure: RefCell::new(None),
        performance: RefCell::new(None),
        host: RefCell::new(None),
        last_diagnostics_refresh: std::cell::Cell::new(None),
        speech_models: RefCell::new(None),
        ask_remove: RefCell::new(None),
        model_removals: RefCell::default(),
        model_installs: RefCell::default(),
        store: RefCell::default(),
        install_cancellation: CancellationToken::new(),
        follow_interval: std::cell::Cell::new(std::time::Duration::from_millis(5)),
        nvidia_gpu: false,
    });
    ui.connect_view_stack_selection();
    TestUi { ui, view_stack }
}

pub(super) use crate::ui::on_gtk_thread;

pub(super) type Wiring = (&'static [&'static str], &'static [&'static str]);

pub(super) fn wired((models, connected): Wiring) -> ConnectionSnapshot {
    let backend = |snap: &&str| BackendIdentity::new(*snap, "provider");
    let mut backends: Vec<_> = models.iter().map(backend).collect();
    backends.sort();
    let active = match connected {
        [] => ActiveBackendState::Disconnected,
        [snap] => ActiveBackendState::Connected(backend(snap)),
        many => ActiveBackendState::MultiplyConnected(many.iter().map(backend).collect()),
    };
    ConnectionSnapshot::new(backends, active)
}

pub(super) const PARAKEET_CONNECTED: Wiring = (&["myna-parakeet"], &["myna-parakeet"]);
pub(super) const PARAKEET_DISCONNECTED: Wiring = (&["myna-parakeet"], &[]);
pub(super) const PARAKEET_CONNECTED_WHISPER_INSTALLED: Wiring =
    (&["myna-parakeet", "myna-whisper"], &["myna-parakeet"]);

pub(super) const WHISPER_CONNECTED_PARAKEET_INSTALLED: Wiring =
    (&["myna-parakeet", "myna-whisper"], &["myna-whisper"]);

pub(super) const NEITHER_CONNECTED: Wiring = (&["myna-parakeet", "myna-whisper"], &[]);

/// Never answers, so a read the UI starts stays in flight.
pub(super) struct UnansweredRepository;

#[async_trait::async_trait(?Send)]
impl BackendRepository for UnansweredRepository {
    async fn discover(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, crate::domain::BackendSurfaceError> {
        std::future::pending().await
    }

    async fn read_snapshot(
        &self,
        _backend: &BackendIdentity,
        _cancellation: CancellationToken,
    ) -> crate::domain::BackendSnapshot {
        std::future::pending().await
    }

    async fn refresh(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, crate::domain::BackendSurfaceError> {
        std::future::pending().await
    }
}

pub(super) fn discovered(connections: Wiring) -> Rc<BackendController> {
    let controller = BackendController::new(Rc::new(UnansweredRepository));
    let request = controller.begin_discovery();
    let snapshot = wired(connections);
    controller.complete_discovery(request, Ok(snapshot));
    controller
}

pub(super) struct ChangingRepository {
    pub(super) machine: RefCell<Wiring>,
    pub(super) reads: std::cell::Cell<usize>,
}

#[async_trait::async_trait(?Send)]
impl BackendRepository for ChangingRepository {
    async fn discover(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, crate::domain::BackendSurfaceError> {
        self.refresh(cancellation).await
    }

    async fn read_snapshot(
        &self,
        backend: &BackendIdentity,
        _cancellation: CancellationToken,
    ) -> crate::domain::BackendSnapshot {
        let mut snapshot = crate::domain::BackendSnapshot::empty(backend.clone());
        snapshot.set_engines(
            crate::domain::parse_engine_options(include_str!(
                "../../tests/fixtures/modelctl-list-engines.json"
            ))
            .expect("fixture parses"),
        );
        snapshot
    }

    async fn refresh(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, crate::domain::BackendSurfaceError> {
        self.reads.set(self.reads.get() + 1);
        Ok(wired(*self.machine.borrow()))
    }
}

/// General over a Parakeet-only machine the test can change, with the
/// first discovery done as startup does it.
pub(super) fn refocusable_ui() -> (Rc<BackendUi>, Rc<ChangingRepository>, adw::Window) {
    ui::register_resources();
    let repository = Rc::new(ChangingRepository {
        machine: RefCell::new(PARAKEET_CONNECTED),
        reads: std::cell::Cell::new(0),
    });
    let repo = Rc::clone(&repository);
    let controller = BackendController::new(repo);
    let snapd = Rc::new(InstallMachine::new(Rc::clone(&repository)));
    let TestUi { ui, .. } = test_ui_ports(controller, Vec::new(), snapd);
    ui.controller.observe({
        let ui = Rc::downgrade(&ui);
        move |event| {
            if let Some(ui) = ui.upgrade() {
                ui.on_controller_event(event);
            }
        }
    });
    let window = adw::Window::builder()
        .default_width(800)
        .default_height(600)
        .content(&ui.overlay)
        .build();
    window.present();
    let request = ui.controller.begin_discovery();
    ui.controller
        .complete_discovery(request, Ok(wired(PARAKEET_CONNECTED)));
    (ui, repository, window)
}

pub(super) fn settle(done: impl Fn() -> bool) {
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while !done() && Instant::now() < deadline {
        if !glib::MainContext::default().iteration(false) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

/// snapd as Install more models sees it: each install a change that
/// downloads while `downloading` holds a percentage, then is done and
/// leaves Whisper installed, unless the test gives `install_snap` an
/// answer; `pending` are changes someone else started.

#[test]
fn a_myna_snap_of_another_build_raises_the_banner() {
    on_gtk_thread(|| {
        let controller = BackendController::new(Rc::new(UnansweredRepository));
        let TestUi { ui, .. } = test_ui(controller);
        let banner = adw::Banner::new("");
        let myna = |version: &str| {
            vec![InstalledSnap {
                name: "myna".into(),
                version: version.into(),
                ..InstalledSnap::default()
            }]
        };
        *ui.installed_snaps.borrow_mut() = myna(env!("MYNA_VERSION"));
        ui.warn_version_skew_on(banner.clone());
        assert!(!banner.is_revealed(), "the same build says nothing");
        *ui.installed_snaps.borrow_mut() = myna("999.0.0");
        ui.show_version_skew();
        assert!(banner.is_revealed());
        let skew = crate::version_skew::skew(env!("MYNA_VERSION"), &ui.installed_snaps.borrow())
            .expect("another build is a skew");
        assert_eq!(banner.title(), skew.title());
        assert!(!banner.title().contains("999.0.0"), "{}", banner.title());
        assert_eq!(banner.button_label().as_deref(), Some("Details"));
    });
}

#[test]
fn the_banners_details_button_opens_both_versions() {
    on_gtk_thread(|| {
        ui::register_resources();
        let controller = BackendController::new(Rc::new(UnansweredRepository));
        let TestUi { ui, .. } = test_ui(controller);
        let banner = adw::Banner::new("");
        let window = adw::Window::builder().content(&banner).build();
        window.present();
        ui.warn_version_skew_on(banner.clone());
        *ui.installed_snaps.borrow_mut() = vec![InstalledSnap {
            name: "myna".into(),
            version: "999.0.0".into(),
            ..InstalledSnap::default()
        }];
        ui.show_version_skew();
        banner.emit_by_name::<()>("button-clicked", &[]);
        let dialog = window.visible_dialog().expect("the Details dialog");
        let dialog = dialog.downcast::<adw::AlertDialog>().unwrap();
        assert!(dialog.body().contains("999.0.0"), "{}", dialog.body());
        window.destroy();
    });
}

pub(super) fn after_the_interval() -> Instant {
    Instant::now() + crate::backend_controller::FOCUS_REDISCOVERY_INTERVAL
}

#[test]
fn regaining_focus_lists_a_model_installed_meanwhile() {
    on_gtk_thread(|| {
        let (ui, repository, window) = refocusable_ui();
        assert_eq!(model_titles(&ui), ["Parakeet"]);
        let dialog = open_speech(&ui);
        let offered_titles = |dialog: &ui::SpeechModels| {
            offered(dialog)
                .into_iter()
                .map(|(title, ..)| title)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            offered_titles(&dialog),
            [
                "Parakeet",
                "Whisper",
                "FunASR",
                "IndicConformer",
                "Nemotron"
            ]
        );

        *repository.machine.borrow_mut() = PARAKEET_CONNECTED_WHISPER_INSTALLED;
        ui.rediscover_on_focus(after_the_interval());
        settle(|| model_titles(&ui).len() == 2);

        assert_eq!(model_titles(&ui), ["Parakeet", "Whisper"]);
        assert_eq!(repository.reads.get(), 1);
        assert_eq!(
            offer_states(&dialog),
            [
                ("Parakeet".to_owned(), "In use".to_owned()),
                ("Whisper".to_owned(), "Installed".to_owned()),
                ("FunASR".to_owned(), "Install".to_owned()),
                ("IndicConformer".to_owned(), "Install".to_owned()),
                ("Nemotron".to_owned(), "Install".to_owned()),
            ],
            "an installed family stays, saying so"
        );

        *repository.machine.borrow_mut() = PARAKEET_CONNECTED_EVERY_FAMILY_INSTALLED;
        ui.rediscover_on_focus(
            after_the_interval() + crate::backend_controller::FOCUS_REDISCOVERY_INTERVAL,
        );
        settle(|| model_titles(&ui).len() == 5);
        assert_eq!(
            offer_states(&dialog),
            [
                ("Parakeet".to_owned(), "In use".to_owned()),
                ("Whisper".to_owned(), "Installed".to_owned()),
                ("FunASR".to_owned(), "Installed".to_owned()),
                ("IndicConformer".to_owned(), "Installed".to_owned()),
                ("Nemotron".to_owned(), "Installed".to_owned()),
            ]
        );
        window.destroy();
    });
}

#[test]
fn installing_the_best_model_meanwhile_moves_the_pill_and_drops_the_hint() {
    on_gtk_thread(|| {
        let (ui, repository, window) = refocusable_ui();
        *repository.machine.borrow_mut() = PARAKEET_CONNECTED_WHISPER_INSTALLED;
        ui.rediscover_on_focus(after_the_interval());
        settle(|| model_titles(&ui).len() == 2);
        ui.set_preferred_languages(vec!["zh_CN".to_owned()]);
        assert_eq!(
            pills(&ui),
            [("Whisper".to_owned(), None), ("Parakeet".to_owned(), None)],
            "no \"Best for\" in a menu while the hint says a better model is to install"
        );
        assert!(install_hint(&ui).is_some());

        *repository.machine.borrow_mut() = PARAKEET_CONNECTED_EVERY_FAMILY_INSTALLED;
        ui.rediscover_on_focus(
            after_the_interval() + crate::backend_controller::FOCUS_REDISCOVERY_INTERVAL,
        );
        settle(|| model_titles(&ui).len() == 4);
        assert_eq!(
            recommended_rows(&ui),
            [
                ("FunASR".to_owned(), true),
                ("IndicConformer".to_owned(), false),
                ("Nemotron".to_owned(), false),
                ("Parakeet".to_owned(), false),
                ("Whisper".to_owned(), false),
            ]
        );
        assert_eq!(install_hint(&ui), None);
        window.destroy();
    });
}

#[test]
fn a_refocus_that_brings_the_best_model_drops_the_hint_but_keeps_the_button() {
    on_gtk_thread(|| {
        let (ui, repository, window) = refocusable_ui();
        ui.set_preferred_languages(vec!["ko_KR".to_owned()]);
        assert_eq!(recommended_rows(&ui), [("Parakeet".to_owned(), false)]);
        assert_eq!(
            install_hint(&ui).as_deref(),
            Some("A better model for 한국어 is available")
        );
        *repository.machine.borrow_mut() = PARAKEET_CONNECTED_FUNASR_INSTALLED;
        ui.rediscover_on_focus(after_the_interval());
        settle(|| model_titles(&ui).len() == 2);
        assert_eq!(
            recommended_rows(&ui),
            [("FunASR".to_owned(), true), ("Parakeet".to_owned(), false)]
        );
        assert_eq!(install_hint(&ui), None);
        window.destroy();
    });
}

#[test]
fn focus_flapping_reads_the_machine_once() {
    on_gtk_thread(|| {
        let (ui, repository, window) = refocusable_ui();
        let at = after_the_interval();
        for _ in 0..5 {
            ui.rediscover_on_focus(at);
        }
        settle(|| !ui.controller.discovery_loading());
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }
        for _ in 0..5 {
            ui.rediscover_on_focus(at);
        }
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }
        assert_eq!(repository.reads.get(), 1);
        window.destroy();
    });
}

#[test]
fn regaining_focus_during_a_model_switch_reads_nothing() {
    on_gtk_thread(|| {
        let (ui, repository, window) = refocusable_ui();
        let operation = ui
            .operation_coordinator
            .begin(OperationKind::BackendSwitch)
            .expect("no operation yet");
        ui.rediscover_on_focus(after_the_interval());
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }
        assert_eq!(repository.reads.get(), 0);
        ui.operation_coordinator.complete(operation.token());
        window.destroy();
    });
}

#[test]
fn an_unchanged_machine_leaves_the_model_tab_alone() {
    on_gtk_thread(|| {
        let (ui, repository, window) = refocusable_ui();
        ui.view_stack.set_visible_child_name("model-settings");
        ui.set_backend_shown(true);
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }
        let shown = ui.backend_slot.child();
        ui.rediscover_on_focus(after_the_interval());
        settle(|| repository.reads.get() == 1 && !ui.controller.discovery_loading());
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }
        assert_eq!(repository.reads.get(), 1);
        assert_eq!(ui.backend_slot.child(), shown, "the page was rebuilt");
        assert_eq!(
            ui.view_stack.visible_child_name().as_deref(),
            Some("model-settings")
        );
        window.destroy();
    });
}
