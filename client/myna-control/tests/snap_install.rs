//! Installing a snap from the onboarding rows: one request as the user, then
//! its change followed to the end, its download reported as it grows.

#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use gio::glib::MainContext;
use myna_control::active_backend::SwitchPlan;
use myna_control::activity::Activity;
use myna_control::adapters::snap::changes::parse_change;
use myna_control::adapters::snap::install::{install_request, store_error};
use myna_control::backend_apply::ApplyPreview;
use myna_control::command::CancellationToken;
use myna_control::domain::CommandResult;
use myna_control::ports::{FailedStep, SystemConfiguratorError, SystemConfiguratorFailure};
use myna_control::provider_install::{ChangeFailure, Follow, follow_change, install};
use myna_control::runtime::PackageRuntime;
use myna_control::text_install::{self, Standing};

type Started = Result<Option<String>, SystemConfiguratorError>;

#[derive(Clone, Default)]
struct Snapd {
    started: Rc<RefCell<VecDeque<Started>>>,
    installs: Rc<RefCell<Vec<String>>>,
    reads: Rc<RefCell<VecDeque<Result<Activity, String>>>>,
    restarts: Rc<RefCell<usize>>,
}

impl Snapd {
    fn starting(started: Started) -> Self {
        Self::default().and_starting(started)
    }

    fn and_starting(self, started: Started) -> Self {
        self.started.borrow_mut().push_back(started);
        self
    }

    fn then(self, change: serde_json::Value) -> Self {
        self.reads
            .borrow_mut()
            .push_back(Ok(parse_change(change).unwrap()));
        self
    }

    fn then_unreadable(self, message: &str) -> Self {
        self.reads.borrow_mut().push_back(Err(message.to_owned()));
        self
    }
}

#[async_trait(?Send)]
impl PackageRuntime for Snapd {
    fn kind(&self) -> myna_control::runtime::RuntimeKind {
        myna_control::runtime::RuntimeKind::Snap
    }

    fn capabilities(&self) -> myna_control::runtime::RuntimeCapabilities {
        myna_control::runtime::RuntimeCapabilities::ALL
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
        *self.restarts.borrow_mut() += 1;
        Ok(())
    }

    async fn install_components(
        &self,
        snap: &str,
        components: &[String],
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        self.installs
            .borrow_mut()
            .push(format!("{snap}+{}", components.join(",")));
        self.started
            .borrow_mut()
            .pop_front()
            .expect("no more installs")
    }

    async fn configure_backend(
        &self,
        _preview: &ApplyPreview,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        unreachable!("an install applies nothing")
    }

    async fn set_up(
        &self,
        _plan: &myna_control::runtime::SetUpPlan,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        unreachable!("an install sets nothing up")
    }

    fn install_request(&self, provider: &str) -> String {
        install_request(provider)
    }

    fn activity_request(&self, id: &str) -> String {
        format!("GET /v2/changes/{id}")
    }

    fn failure_evidence(
        &self,
        error: &SystemConfiguratorError,
        provider: &str,
        retrying: bool,
    ) -> Option<String> {
        let error = store_error(&Err(error.clone()))?;
        (!retrying || error.transient()).then(|| error.evidence(provider, retrying))
    }

    async fn install_provider(
        &self,
        snap: &str,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        self.installs.borrow_mut().push(snap.to_owned());
        self.started
            .borrow_mut()
            .pop_front()
            .expect("no more installs")
    }

    async fn activity(
        &self,
        change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<Activity, String> {
        assert_eq!(change_id, "12");
        self.reads
            .borrow_mut()
            .pop_front()
            .expect("the change was read after it finished")
    }
}

fn change(ready: bool, downloads: &[(u64, u64)]) -> serde_json::Value {
    let tasks: Vec<serde_json::Value> = downloads
        .iter()
        .map(|(done, total)| {
            let status = if done == total { "Done" } else { "Doing" };
            serde_json::json!({"kind": "download-snap", "status": status,
                "progress": {"label": "myna", "done": done, "total": total}})
        })
        .collect();
    serde_json::json!({"id": "12", "kind": "install-snap", "ready": ready,
        "status": if ready { "Done" } else { "Doing" },
        "summary": "Install \"myna\" snap from \"latest/edge\" channel", "tasks": tasks})
}

fn failed(err: serde_json::Value, status: &str) -> serde_json::Value {
    let mut change = change(true, &[]);
    change["status"] = status.into();
    change["err"] = err;
    change
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    MainContext::new().block_on(future)
}

fn no_sleep(_: Duration) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(std::future::ready(()))
}

fn follow(cancellation: CancellationToken) -> Follow<'static> {
    Follow {
        interval: Duration::from_millis(1),
        sleep: &no_sleep,
        cancellation,
    }
}

fn run(snapd: &Snapd) -> (Result<(), SystemConfiguratorError>, Vec<Option<u8>>) {
    let reported = RefCell::new(Vec::new());
    let outcome = block_on(install(
        snapd,
        "myna",
        100,
        &follow(CancellationToken::new()),
        &|percent| reported.borrow_mut().push(percent),
    ));
    (outcome, reported.into_inner())
}

#[test]
fn an_install_reports_its_download_until_the_change_is_done() {
    let snapd = Snapd::starting(Ok(Some("12".to_owned())))
        .then(change(false, &[(1, 1)]))
        .then(change(false, &[(40, 100)]))
        .then(change(false, &[(40, 100)]))
        .then(change(false, &[(90, 100)]))
        .then(change(true, &[(100, 100)]));

    let (outcome, reported) = run(&snapd);

    assert_eq!(outcome, Ok(()));
    assert_eq!(*snapd.installs.borrow(), ["myna"]);
    // Each new percentage once; the cache's 1/1 counts no bytes, and holds
    // the install at 0 rather than showing none.
    assert_eq!(reported, [Some(0), Some(40), Some(90)]);
}

/// A second download announcing its size raises the total, which must not
/// read as the install going backwards.
#[test]
fn the_reported_percentage_never_goes_down() {
    let snapd = Snapd::starting(Ok(Some("12".to_owned())))
        .then(change(false, &[(80, 100)]))
        .then(change(false, &[(100, 100), (1, 300)]))
        .then(change(true, &[]));

    assert_eq!(run(&snapd).1, [Some(80)]);
}

/// Mounting, hooks and services come after the downloads: the percentage
/// stays where the downloads left it, and the next download's bytes add to
/// it.
#[test]
fn the_percentage_holds_between_downloads() {
    let snapd = Snapd::starting(Ok(Some("12".to_owned())))
        .then(change(false, &[(60, 100)]))
        .then(change(false, &[(100, 100)]))
        .then(change(false, &[(100, 100), (10, 300)]))
        .then(change(false, &[(100, 100), (300, 300)]))
        .then(change(true, &[]));

    assert_eq!(run(&snapd).1, [Some(60), Some(100)]);
}

#[test]
fn an_installed_snap_has_nothing_to_follow() {
    let snapd = Snapd::starting(Ok(None));

    assert_eq!(run(&snapd), (Ok(()), Vec::new()));
}

#[test]
fn a_refused_request_is_the_install_failing() {
    let refused = SystemConfiguratorError::request_authorization_denied(
        install_request("myna"),
        401,
        "access denied",
    );
    let snapd = Snapd::starting(Err(refused.clone()));

    assert_eq!(run(&snapd).0, Err(refused));
}

/// snapd accepted the request (202) and the change failed after it: the
/// report names that request and what snapd said went wrong.
#[test]
fn a_failed_change_names_the_request_that_started_it() {
    let snapd = Snapd::starting(Ok(Some("12".to_owned())))
        .then(failed("cannot perform the following tasks".into(), "Error"));

    assert_eq!(
        run(&snapd).0,
        Err(SystemConfiguratorError::request_execution(
            install_request("myna"),
            Some(202),
            "cannot perform the following tasks",
        ))
    );
    assert_eq!(*snapd.installs.borrow(), ["myna"]);
}

const STORE_TIMEOUT: &str = "cannot perform the following tasks:\n- Fetch and check assertions \
    for snap \"myna\" (37) (cannot fetch assertion: got unexpected HTTP status code 408 via GET \
    to \"https://api.snapcraft.io/v2/assertions/snap-declaration/16/x?max-format=7\")";

/// The store timing out is the store's moment, not the install failing.
#[test]
fn a_store_timeout_is_installed_once_more() {
    let snapd = Snapd::starting(Ok(Some("12".to_owned())))
        .then(failed(STORE_TIMEOUT.into(), "Error"))
        .and_starting(Ok(Some("12".to_owned())))
        .then(change(true, &[]));

    assert_eq!(run(&snapd).0, Ok(()));
    assert_eq!(*snapd.installs.borrow(), ["myna", "myna"]);
}

#[test]
fn a_store_failing_twice_fails_the_install() {
    let snapd = Snapd::starting(Ok(Some("12".to_owned())))
        .then(failed(STORE_TIMEOUT.into(), "Error"))
        .and_starting(Ok(Some("12".to_owned())))
        .then(failed(STORE_TIMEOUT.into(), "Error"));

    let outcome = run(&snapd).0;

    assert!(
        matches!(&outcome, Err(SystemConfiguratorError::Execution { message, .. }) if message.contains("408")),
        "{outcome:?}"
    );
    assert_eq!(*snapd.installs.borrow(), ["myna", "myna"]);
}

/// A store answer that will not change on asking again.
#[test]
fn a_store_refusal_is_not_asked_again() {
    let refusal = STORE_TIMEOUT.replace("408", "404");
    let snapd = Snapd::starting(Ok(Some("12".to_owned()))).then(failed(refusal.into(), "Error"));

    assert!(run(&snapd).0.is_err());
    assert_eq!(*snapd.installs.borrow(), ["myna"]);
}

#[test]
fn a_change_undone_without_an_error_is_still_a_failure() {
    let snapd =
        Snapd::starting(Ok(Some("12".to_owned()))).then(failed(serde_json::Value::Null, "Undone"));

    let outcome = run(&snapd).0;

    assert!(
        matches!(&outcome, Err(SystemConfiguratorError::Execution { message, .. }) if message.contains("Undone")),
        "{outcome:?}"
    );
}

#[test]
fn a_change_that_cannot_be_read_names_the_read() {
    let snapd = (0..10).fold(
        Snapd::starting(Ok(Some("12".to_owned()))).then(change(false, &[(1, 2)])),
        |snapd, _| snapd.then_unreadable("snapd went away"),
    );

    let outcome = run(&snapd).0;

    assert_eq!(
        outcome
            .as_ref()
            .err()
            .and_then(SystemConfiguratorError::step),
        Some(&FailedStep::Request {
            request: "GET /v2/changes/12".to_owned(),
            http_status: None,
        })
    );
}

/// snapd restarting mid-install, as a refresh of snapd does, is no failure.
#[test]
fn a_change_read_that_fails_briefly_is_read_again() {
    let snapd = Snapd::starting(Ok(Some("12".to_owned())))
        .then_unreadable("snapd went away")
        .then(change(false, &[(1, 2)]))
        .then_unreadable("snapd went away");
    let snapd = (0..8)
        .fold(snapd, |snapd, _| snapd.then_unreadable("snapd went away"))
        .then(change(true, &[(2, 2)]));

    assert_eq!(run(&snapd).0, Ok(()));
    assert!(snapd.reads.borrow().is_empty());
}

/// Closing the wizard stops following; snapd's change carries on.
#[test]
fn a_cancelled_follow_stops_reading() {
    let snapd = Snapd::default().then(change(false, &[(1, 2)]));
    let cancellation = CancellationToken::new();
    cancellation.cancel();

    let outcome = block_on(follow_change(
        &snapd,
        "12",
        100,
        &follow(cancellation),
        &|_| {},
    ));

    assert_eq!(outcome, Err(ChangeFailure::Cancelled));
    assert_eq!(snapd.reads.borrow().len(), 1);
}

/// The wizard closed while its install ran: no failure to report.
#[test]
fn an_install_whose_follow_is_cancelled_is_cancelled() {
    let snapd = Snapd::starting(Ok(Some("12".to_owned()))).then(change(false, &[(1, 2)]));
    let cancellation = CancellationToken::new();
    let cancel = cancellation.clone();

    let outcome = block_on(install(&snapd, "myna", 100, &follow(cancellation), &|_| {
        cancel.cancel();
    }));

    assert_eq!(outcome, Err(SystemConfiguratorError::Cancelled));
}

/// How many times installing a component of a connected text provider
/// restarted the daemon, which was or was not `dictating`.
fn restarts_after_a_component(dictating: bool) -> usize {
    let snapd = Snapd::starting(Ok(Some("12".to_owned()))).then(change(true, &[]));
    let sleep = |_| -> Pin<Box<dyn Future<Output = ()>>> { Box::pin(std::future::ready(())) };
    let follow = Follow {
        interval: Duration::ZERO,
        sleep: &sleep,
        cancellation: CancellationToken::new(),
    };
    let standing = Standing {
        installed: true,
        connected: true,
        network: false,
    };
    block_on(text_install::install(
        &snapd,
        "myna-translation",
        &["model-translate-en-fr".to_owned()],
        standing,
        &follow,
        std::future::ready(dictating),
    ))
    .expect("the component installs");
    assert_eq!(
        *snapd.installs.borrow(),
        ["myna-translation+model-translate-en-fr"]
    );
    let restarts = snapd.restarts.borrow();
    *restarts
}

/// Installing a component sets the provider's security profiles up again,
/// which unmounts every connected share from the running daemon.
#[test]
fn a_component_install_restarts_the_daemon_unless_it_is_dictating() {
    assert_eq!(restarts_after_a_component(false), 1);
    assert_eq!(restarts_after_a_component(true), 0);
}

#[test]
fn a_configurator_that_cannot_restart_a_service_says_so() {
    let snapd = Snapd::default();
    let failure = block_on(text_install::restart(
        &snapd,
        "myna-piper",
        CancellationToken::new(),
    ))
    .unwrap_err();
    assert!(
        failure.to_string().contains("not supported here"),
        "{failure}"
    );
}
