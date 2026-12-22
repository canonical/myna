//! Tests that drive the snap adapter's modelctl and snap commands.

use super::*;
use crate::adapters::snap::modelctl::{
    parse_engine_options, parse_model_options, parse_modelctl_config,
};
use crate::domain::{ActiveBackendState, BackendSurface, ConfigValue};

fn parakeet() -> BackendIdentity {
    BackendIdentity::new("myna-parakeet", "provider")
}

fn whisper() -> BackendIdentity {
    BackendIdentity::new("myna-whisper", "provider")
}

fn funasr() -> BackendIdentity {
    BackendIdentity::new("myna-funasr", "provider")
}

fn discovery_connected_parakeet() -> ConnectionSnapshot {
    ConnectionSnapshot::new(
        vec![
            BackendIdentity::new("myna-parakeet", "provider"),
            BackendIdentity::new("myna-whisper", "provider"),
        ],
        ActiveBackendState::Connected(BackendIdentity::new("myna-parakeet", "provider")),
    )
}

fn discovery_only_parakeet() -> ConnectionSnapshot {
    ConnectionSnapshot::new(
        vec![BackendIdentity::new("myna-parakeet", "provider")],
        ActiveBackendState::Connected(BackendIdentity::new("myna-parakeet", "provider")),
    )
}

fn discovery_multi_connected() -> ConnectionSnapshot {
    ConnectionSnapshot::new(
        vec![
            BackendIdentity::new("myna-parakeet", "provider"),
            BackendIdentity::new("myna-whisper", "provider"),
        ],
        ActiveBackendState::MultiplyConnected(vec![
            BackendIdentity::new("myna-parakeet", "provider"),
            BackendIdentity::new("myna-whisper", "provider"),
        ]),
    )
}

fn discovery_three() -> ConnectionSnapshot {
    ConnectionSnapshot::new(
        vec![
            BackendIdentity::new("myna-funasr", "provider"),
            BackendIdentity::new("myna-parakeet", "provider"),
            BackendIdentity::new("myna-whisper", "provider"),
        ],
        ActiveBackendState::Connected(BackendIdentity::new("myna-parakeet", "provider")),
    )
}

fn provider_get_verbose_true() -> BackendSnapshot {
    let mut snapshot = BackendSnapshot::empty(parakeet());
    snapshot.set_backend_configuration(
        parse_modelctl_config("verbose: true\n").expect("modelctl parse"),
    );
    snapshot
}

fn provider_get_verbose_false() -> BackendSnapshot {
    let mut snapshot = BackendSnapshot::empty(parakeet());
    snapshot.set_backend_configuration(
        parse_modelctl_config("verbose: false\n").expect("modelctl parse"),
    );
    snapshot
}

fn partial_snapshot() -> BackendSnapshot {
    let mut snapshot = BackendSnapshot::empty(parakeet());
    snapshot.set_backend_configuration(
        parse_modelctl_config("verbose: true\n").expect("modelctl parse"),
    );
    snapshot.add_error(BackendSurfaceError::new(
        BackendSurface::Status,
        "modelctl status failed",
        "connection refused",
    ));
    snapshot
}

#[test]
fn discovery_populates_pages_and_emits_events() {
    let controller = BackendController::detached();
    let events = Rc::new(RefCell::new(Vec::new()));
    {
        let events = Rc::clone(&events);
        controller.observe(move |event| events.borrow_mut().push(event.clone()));
    }

    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));

    let pages = controller.pages();
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0].identity(), &parakeet());
    assert_eq!(pages[0].connection(), ConnectionKind::Connected);
    assert_eq!(pages[1].identity(), &whisper());
    assert_eq!(pages[1].connection(), ConnectionKind::Disconnected);
    assert!(
        events
            .borrow()
            .iter()
            .any(|event| matches!(event, ControllerEvent::DiscoveryChanged))
    );
}

#[test]
fn successful_empty_discovery_emits_completion() {
    let controller = BackendController::detached();
    let events = Rc::new(RefCell::new(Vec::new()));
    {
        let events = Rc::clone(&events);
        controller.observe(move |event| events.borrow_mut().push(event.clone()));
    }

    let request = controller.begin_discovery();
    controller.complete_discovery(
        request,
        Ok(ConnectionSnapshot::new(
            vec![],
            ActiveBackendState::Disconnected,
        )),
    );

    assert!(!controller.discovery_loading());
    assert_eq!(controller.pages(), <[BackendPage; 0]>::default());
    assert!(
        events
            .borrow()
            .iter()
            .any(|event| matches!(event, ControllerEvent::DiscoveryChanged))
    );
}

#[test]
fn removed_backend_page_disappears_and_inflight_snapshot_is_cancelled() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));
    let snapshot_request = controller
        .begin_snapshot("myna-whisper")
        .expect("whisper snapshot request");
    let token = snapshot_request.token();

    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_only_parakeet()));

    assert!(token.is_cancelled(), "whisper snapshot token cancelled");
    let pages = controller.pages();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].identity(), &parakeet());
    assert!(controller.page("myna-whisper").is_none());
}

#[test]
fn partial_snapshot_is_visible_with_errors() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));

    let snapshot_request = controller.begin_snapshot("myna-parakeet").unwrap();
    controller.complete_snapshot(snapshot_request, partial_snapshot());

    let page = controller.page("myna-parakeet").expect("page exists");
    assert!(page.partial(), "partial snapshots must be flagged");
    assert!(!page.errors().is_empty(), "surface errors surfaced");
    assert!(
        page.rows().iter().any(|row| row.key() == "verbose"),
        "known data still shown"
    );
    assert!(!page.loading());
}

#[test]
fn every_connected_model_reads_connected_whichever_is_preferred() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    let three = ConnectionSnapshot::new(
        vec![funasr(), parakeet(), whisper()],
        ActiveBackendState::MultiplyConnected(vec![funasr(), parakeet(), whisper()]),
    )
    .prefer(Some("myna-parakeet"));
    controller.complete_discovery(request, Ok(three));

    let kinds: Vec<_> = controller
        .pages()
        .iter()
        .map(BackendPage::connection)
        .collect();
    assert_eq!(kinds, vec![ConnectionKind::Connected; 3]);
}

#[test]
fn several_connected_models_are_each_active() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_multi_connected()));

    let pages = controller.pages();
    assert_eq!(pages.len(), 2);
    assert!(
        pages
            .iter()
            .all(|page| page.connection() == ConnectionKind::Connected)
    );
    assert!(matches!(
        controller.connection_snapshot().active_state(),
        ActiveBackendState::MultiplyConnected(_)
    ));
}

#[test]
fn connection_changes_emit_backend_page_rebuild_events() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));
    let events = Rc::new(RefCell::new(Vec::new()));
    {
        let events = Rc::clone(&events);
        controller.observe(move |event| events.borrow_mut().push(event.clone()));
    }

    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_multi_connected()));

    assert!(events.borrow().iter().any(
        |event| matches!(event, ControllerEvent::BackendChanged(identity)
            if identity == &whisper())
    ));
}

#[test]
fn refresh_start_emits_loading_event() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_only_parakeet()));
    let events = Rc::new(RefCell::new(Vec::new()));
    {
        let events = Rc::clone(&events);
        controller.observe(move |event| events.borrow_mut().push(event.clone()));
    }

    let _request = controller.begin_snapshot("myna-parakeet").unwrap();

    assert!(controller.page("myna-parakeet").unwrap().loading());
    assert_eq!(
        events.borrow().as_slice(),
        &[ControllerEvent::BackendChanged(parakeet())]
    );
}

#[test]
fn stale_snapshot_response_is_ignored_when_arriving_after_newer_one() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));

    let first = controller.begin_snapshot("myna-parakeet").unwrap();
    let second = controller.begin_snapshot("myna-parakeet").unwrap();
    assert!(first.token().is_cancelled(), "prior token cancelled");

    controller.complete_snapshot(second, provider_get_verbose_true());
    // Stale earlier response arrives after the newer one.
    controller.complete_snapshot(first, provider_get_verbose_false());

    let page = controller.page("myna-parakeet").expect("page exists");
    let row = page
        .rows()
        .iter()
        .find(|row| row.key() == "verbose")
        .expect("verbose row");
    assert_eq!(row.value(), &ConfigValue::Boolean(true));
}

#[test]
fn stale_discovery_response_is_ignored_when_arriving_after_newer_one() {
    let controller = BackendController::detached();
    let first = controller.begin_discovery();
    let second = controller.begin_discovery();
    assert!(first.token().is_cancelled());

    controller.complete_discovery(second, Ok(discovery_three()));
    controller.complete_discovery(first, Ok(discovery_only_parakeet()));

    let pages = controller.pages();
    assert_eq!(pages.len(), 3);
    assert!(pages.iter().any(|page| page.identity() == &parakeet()));
    assert!(pages.iter().any(|page| page.identity() == &whisper()));
    assert!(pages.iter().any(|page| page.identity() == &funasr()));
}

#[test]
fn cancel_all_cancels_discovery_and_snapshot_tokens() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));

    let snapshot_request = controller.begin_snapshot("myna-parakeet").unwrap();
    let snapshot_token = snapshot_request.token();
    let discovery_request = controller.begin_discovery();
    let discovery_token = discovery_request.token();

    controller.cancel_all();

    assert!(snapshot_token.is_cancelled());
    assert!(discovery_token.is_cancelled());
    assert!(!controller.discovery_loading());
}

#[test]
fn cancel_page_only_cancels_that_backends_token() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));

    let parakeet_request = controller.begin_snapshot("myna-parakeet").unwrap();
    let whisper_request = controller.begin_snapshot("myna-whisper").unwrap();

    controller.cancel_page("myna-parakeet");

    assert!(parakeet_request.token().is_cancelled());
    assert!(!whisper_request.token().is_cancelled());
}

#[test]
fn discovery_failure_reports_error_without_removing_existing_pages() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));

    let events = Rc::new(RefCell::new(Vec::new()));
    {
        let events = Rc::clone(&events);
        controller.observe(move |event| events.borrow_mut().push(event.clone()));
    }

    let request = controller.begin_discovery();
    let error = BackendSurfaceError::new(
        BackendSurface::Connections,
        "snap connections failed",
        "authorization required",
    );
    controller.complete_discovery(request, Err(error.clone()));

    assert_eq!(controller.pages().len(), 2, "prior pages preserved");
    assert_eq!(controller.last_discovery_error(), Some(error.clone()));
    assert!(events.borrow().iter().any(
        |event| matches!(event, ControllerEvent::DiscoveryFailed(actual) if actual == &error)
    ));

    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));
    assert_eq!(controller.last_discovery_error(), None);
}

#[test]
fn model_and_engine_choices_come_from_modelctl_options() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));

    let mut snapshot = BackendSnapshot::empty(parakeet());
    snapshot.set_backend_configuration(
        parse_modelctl_config("verbose: true\n").expect("modelctl parse"),
    );
    let models = parse_model_options(
        r#"{"active-model":"parakeet-ctc-en","models":[{"name":"parakeet-ctc-en"},{"name":"parakeet-tdt-en"}]}"#,
    )
    .unwrap();
    snapshot.set_models(models);
    let engines = parse_engine_options(
        r#"{"active-engine":"onnxruntime","engines":[{"name":"onnxruntime","compatible":true,"model":{"default":"parakeet-ctc-en","options":["parakeet-ctc-en"]}},{"name":"tensorrt","compatible":true,"model":{"default":"parakeet-ctc-en","options":["parakeet-ctc-en"]}}]}"#,
    )
    .unwrap();
    snapshot.set_engines(engines);

    let snapshot_request = controller.begin_snapshot("myna-parakeet").unwrap();
    controller.complete_snapshot(snapshot_request, snapshot);

    let page = controller.page("myna-parakeet").expect("page exists");
    let model_row = page
        .rows()
        .iter()
        .find(|row| row.key() == "model")
        .expect("model row");
    assert_eq!(
        model_row.choices(),
        &["parakeet-ctc-en".to_owned(), "parakeet-tdt-en".to_owned(),]
    );
    let engine_row = page
        .rows()
        .iter()
        .find(|row| row.key() == "engine")
        .expect("engine row");
    assert_eq!(
        engine_row.choices(),
        &["onnxruntime".to_owned(), "tensorrt".to_owned()]
    );
}

fn recorded(controller: &BackendController) -> Rc<RefCell<Vec<ControllerEvent>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    controller.observe({
        let events = Rc::clone(&events);
        move |event| events.borrow_mut().push(event.clone())
    });
    events
}

fn discovered_parakeet() -> Rc<BackendController> {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));
    controller
}

fn later() -> Instant {
    Instant::now() + FOCUS_REDISCOVERY_INTERVAL
}

#[test]
fn focus_rediscovery_waits_out_the_interval_after_any_discovery() {
    let controller = discovered_parakeet();
    assert!(controller.begin_focus_discovery(Instant::now()).is_none());
    let request = controller
        .begin_focus_discovery(later())
        .expect("admitted once the interval passed");
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));
    assert!(
        controller.begin_focus_discovery(later()).is_none(),
        "a focus rediscovery starts the interval again"
    );
}

#[test]
fn focus_rediscovery_is_refused_while_any_discovery_runs() {
    let controller = discovered_parakeet();
    let _explicit = controller.begin_discovery();
    let far = later() + FOCUS_REDISCOVERY_INTERVAL * 100;
    assert!(controller.begin_focus_discovery(far).is_none());

    let controller = discovered_parakeet();
    assert!(controller.begin_focus_discovery(later()).is_some());
    assert!(
        controller.begin_focus_discovery(far).is_none(),
        "a second focus rediscovery joins the first"
    );
}

#[test]
fn an_unchanged_focus_rediscovery_announces_nothing() {
    let controller = discovered_parakeet();
    let events = recorded(&controller);
    let request = controller.begin_focus_discovery(later()).expect("admitted");
    assert!(!controller.discovery_loading(), "it shows no loading state");
    assert!(controller.complete_discovery(request, Ok(discovery_connected_parakeet())));
    assert!(events.borrow().is_empty(), "{:?}", events.borrow());
    assert!(!controller.discovery_loading());
}

#[test]
fn a_focus_rediscovery_announces_a_newly_installed_backend() {
    let controller = discovered_parakeet();
    let events = recorded(&controller);
    let request = controller.begin_focus_discovery(later()).expect("admitted");
    controller.complete_discovery(request, Ok(discovery_three()));
    assert!(controller.page("myna-funasr").is_some());
    assert!(
        events
            .borrow()
            .iter()
            .any(|event| matches!(event, ControllerEvent::DiscoveryChanged))
    );
    assert!(
        !events
            .borrow()
            .iter()
            .any(|event| matches!(event, ControllerEvent::DiscoveryStarted))
    );
}

#[test]
fn an_explicit_discovery_supersedes_a_focus_one() {
    let controller = discovered_parakeet();
    let focus = controller.begin_focus_discovery(later()).expect("admitted");
    let explicit = controller.begin_discovery();
    assert!(focus.token().is_cancelled());
    assert!(controller.discovery_loading());
    assert!(!controller.complete_discovery(focus, Ok(discovery_three())));
    assert!(controller.complete_discovery(explicit, Ok(discovery_connected_parakeet())));
    assert!(controller.page("myna-funasr").is_none());
}

#[test]
fn a_focus_rediscovery_reports_a_failure_once() {
    let controller = discovered_parakeet();
    let events = recorded(&controller);
    let error = BackendSurfaceError::new(
        BackendSurface::Connections,
        "snap connections failed",
        "snapd is not running",
    );
    let failed = |controller: &BackendController, at| {
        let request = controller.begin_focus_discovery(at).expect("admitted");
        controller.complete_discovery(request, Err(error.clone()));
    };
    failed(&controller, later());
    failed(&controller, later() + FOCUS_REDISCOVERY_INTERVAL);
    let failures = events
        .borrow()
        .iter()
        .filter(|event| matches!(event, ControllerEvent::DiscoveryFailed(_)))
        .count();
    assert_eq!(failures, 1);

    let request = controller
        .begin_focus_discovery(later() + FOCUS_REDISCOVERY_INTERVAL * 2)
        .expect("admitted");
    controller.complete_discovery(request, Ok(discovery_connected_parakeet()));
    assert_eq!(controller.last_discovery_error(), None);
    assert!(
        matches!(
            events.borrow().last(),
            Some(ControllerEvent::DiscoveryChanged)
        ),
        "recovering clears the failure"
    );
}
