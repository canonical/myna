//! `portal` — the dictation shortcut owned by the desktop's
//! `org.freedesktop.portal.GlobalShortcuts` portal.
//!
//! The daemon creates portal sessions on demand and binds one `dictate`
//! shortcut. Each physical press pokes the same
//! [`ControlTrigger`](super::control::ControlTrigger) the control socket
//! feeds, so toggle parity, autorepeat suppression and the controller's
//! `resync`/`discard_pending` behaviour are shared by both paths.
//!
//! # Lazy binding and restarts
//!
//! `BindShortcuts` shows the desktop's confirmation dialog, so the daemon
//! never calls it at login. On startup it quietly checks `ListShortcuts` on a
//! fresh session: a shortcut confirmed by an earlier daemon is reattached
//! without a dialog where the portal supports it. Otherwise the portal
//! supervisor waits for the first dictation attempt (`Toggle` over D-Bus or
//! the control socket) and binds then. Myna Settings' first run can use that
//! same path by poking `Toggle`; no separate request method is needed.
//!
//! Once the user has asked for the shortcut, the supervision is the earlier
//! behaviour: `BindShortcuts` is single-flight (one request and one dialog per
//! first use), a session `Closed` signal or a portal whose bus name goes away
//! makes it bind a fresh session, failures back off, and a user cancellation
//! stops trying and leaves the control socket as the fallback.
//!
//! On shutdown the supervisor closes a pending `Request` (so the desktop's
//! dialog is dismissed rather than stacked by the next daemon) and closes its
//! session. A restarted daemon starts again in the quiet, no-dialog state.
//!
//! The portal is the primary path because it is the only way a confined
//! daemon can own a global key on Wayland: the desktop shows its own
//! confirmation/rebinding dialog, and the binding survives logins. When the
//! portal is unavailable (no backend yet, no session bus yet, or the user
//! cancels), the daemon leaves the control socket in place;
//! `--install-shortcut` remains the manual fallback.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

use super::control::Poke;
use crate::dbus::{PropertyValue, SharedBus};

/// The shortcut id the daemon registers.
pub const SHORTCUT_ID: &str = "dictate";
/// The description shown in the desktop's shortcut dialog.
pub const DESCRIPTION: &str = "Start or stop dictation";
/// The key the portal asks for when the user has no binding yet.
///
/// It is only a preference: the portal's dialog lets the user confirm or
/// change it, and the portal remembers the result for this app.
pub const PREFERRED_TRIGGER: &str = "<Super>t";

/// The portal's bus name; the session and its signals belong to its owner.
const PORTAL_NAME: &str = "org.freedesktop.portal.Desktop";

/// First retry delay; doubles per failure up to [`RETRY_MAX`].
const RETRY_START: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// `CreateSession`, `ListShortcuts` and `Close` do not involve a dialog, so
/// they must answer promptly.
const CREATE_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// How far the binding request has got. It only moves forward: `Idle` (no
/// dictation attempted yet), `Requested` (the user tried to dictate) and
/// `Shutdown` (the daemon is closing a pending request and stopping).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Requested,
    Shutdown,
}

/// Ask the portal task to bind on first use, or to stop and clean up.
///
/// The daemon keeps one clone and installs a callback on its [`Poke`] that
/// calls [`Binding::request`]; Toggle over D-Bus and the control socket both
/// pass through it. Calling `request` again (a second press while the dialog
/// is open) is a no-op, so there is one pending bind per first use.
#[derive(Clone)]
pub struct Binding {
    phase: Arc<watch::Sender<Phase>>,
}

impl Default for Binding {
    fn default() -> Self {
        Self::new()
    }
}

impl Binding {
    pub fn new() -> Self {
        let (phase, _rx) = watch::channel(Phase::Idle);
        Self {
            phase: Arc::new(phase),
        }
    }

    /// The first dictation attempt: bind the shortcut if it is not already.
    pub fn request(&self) {
        self.phase.send_if_modified(|phase| {
            if *phase == Phase::Idle {
                *phase = Phase::Requested;
                true
            } else {
                false
            }
        });
    }

    /// Gracefully stop the portal task: close a pending request and session.
    pub fn shutdown(&self) {
        self.phase.send_replace(Phase::Shutdown);
    }

    /// Where the binding request currently stands.
    pub fn phase(&self) -> Phase {
        *self.phase.borrow()
    }

    fn watch(&self) -> watch::Receiver<Phase> {
        self.phase.subscribe()
    }
}

/// The portal's view of one physical press.
///
/// GNOME emits `Activated` once per press, but the protocol permits repeats
/// while the key is held. A press pokes once and stays ignored until
/// `Deactivated`, which is also what keeps a held key from toggling twice.
#[derive(Debug, Default)]
struct Presses {
    held: bool,
}

impl Presses {
    /// Whether this `Activated` is a new press.
    fn activated(&mut self) -> bool {
        if self.held {
            return false;
        }
        self.held = true;
        true
    }

    /// A release, or the end of the portal session.
    fn released(&mut self) {
        self.held = false;
    }
}

/// Why the portal path stopped.
#[derive(Debug)]
enum Failure {
    /// The portal answered, but the user cancelled or the request was refused.
    Declined(String),
    /// A transport or protocol failure; another attempt may work.
    Failed(String),
    /// The daemon is shutting down: close the pending request and stop.
    Shutdown,
}

impl Failure {
    fn failed(error: impl std::fmt::Display) -> Self {
        Self::Failed(error.to_string())
    }
}

/// How a bound (or quiet) portal session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    /// A bound session ended: rebind without another first-use request.
    Bound,
    /// A quiet session ended before any shortcut was bound: try again quietly.
    Unbound,
}

/// Register the shortcut with the desktop and poke `poke` on every press.
///
/// The portal is quiet until `binding` asks for a bind or a previous binding
/// can be reattached. Never returns on success; a portal session ending (the
/// portal closed it, or restarted) is followed by a fresh bind once the user
/// has asked. A refusal stops the loop and leaves the control socket as the
/// fallback. No error escapes: the daemon's other activation paths must
/// survive a missing or broken portal.
pub async fn serve(poke: Poke, bus: Option<SharedBus>, binding: Binding) {
    let mut phase = binding.watch();
    let mut delay = RETRY_START;
    let mut first = true;
    let mut portal_active = false;
    // This process has attached a binding session; if it ends, rebind the
    // shortcut as before instead of returning to the quiet startup path.
    let mut bound = false;
    loop {
        match run_once(&poke, &bus, &mut phase, &binding, bound, &mut portal_active).await {
            Ok(Ended::Bound) => {
                myna_core::info_log!(
                    "trigger",
                    "portal session ended; binding the shortcut again"
                );
                delay = RETRY_START;
                bound = true;
            }
            Ok(Ended::Unbound) => {
                // The unused startup session went away; retry quietly. Nothing
                // has been bound, so there is no dialog to reopen.
                delay = RETRY_START;
            }
            Err(Failure::Declined(why)) => {
                myna_core::info_log!(
                    "trigger",
                    "portal shortcut not bound: {why}; falling back to the control socket"
                );
                if portal_active {
                    publish_activation(&bus, "control").await;
                }
                return;
            }
            Err(Failure::Failed(why)) => {
                if first {
                    myna_core::info_log!(
                        "trigger",
                        "portal shortcut unavailable ({why}); retrying"
                    );
                    first = false;
                } else {
                    myna_core::dbg_log!("trigger", "portal shortcut still unavailable ({why})");
                }
                if portal_active {
                    publish_activation(&bus, "control").await;
                    portal_active = false;
                }
                let sleep = tokio::time::sleep(delay);
                tokio::select! {
                    biased;
                    _ = shutdown_signalled(phase.clone()) => return,
                    () = sleep => {}
                }
                delay = (delay * 2).min(RETRY_MAX);
            }
            Err(Failure::Shutdown) => {
                if portal_active {
                    publish_activation(&bus, "control").await;
                }
                return;
            }
        }
    }
}

/// One portal session: create it, quietly reattach or wait for first use, then
/// bind if asked, and listen once bound.
async fn run_once(
    poke: &Poke,
    bus: &Option<SharedBus>,
    phase: &mut watch::Receiver<Phase>,
    binding: &Binding,
    bound: bool,
    portal_active: &mut bool,
) -> Result<Ended, Failure> {
    if binding.phase() == Phase::Shutdown {
        return Err(Failure::Shutdown);
    }
    let connection = Connection::session().await.map_err(Failure::failed)?;
    // Watch the portal's bus name before any portal call: a portal that
    // leaves or is replaced takes the session with it, even while this
    // connection stays up, and a watch added after binding could miss it.
    let dbus = zbus::fdo::DBusProxy::new(&connection)
        .await
        .map_err(Failure::failed)?;
    let mut portal_gone = dbus
        .receive_name_owner_changed_with_args(&[(0, PORTAL_NAME)])
        .await
        .map_err(Failure::failed)?;
    let proxy = GlobalShortcutsProxy::new(&connection)
        .await
        .map_err(Failure::failed)?;
    let session = create_session(&connection, &proxy, phase).await?;
    let session_proxy = match build_session_proxy(&connection, &session).await {
        Ok(proxy) => proxy,
        Err(error) => {
            // The portal created this session before the proxy failed: close
            // it through the raw method instead of leaking it.
            close_session_path(&connection, &session).await;
            return Err(Failure::failed(error));
        }
    };
    if binding.phase() == Phase::Shutdown {
        close_session(&session_proxy).await;
        return Err(Failure::Shutdown);
    }
    let outcome = async {
        // The portal can withdraw the binding by closing the session.
        // Subscribe before binding, so a Closed during the dialog cannot be
        // missed.
        let mut closed = session_proxy
            .receive_closed()
            .await
            .map_err(Failure::failed)?;
        // Subscribe before binding: the user can press the shortcut as soon as
        // they confirm the dialog, before the response reaches us. One stream
        // for both signals keeps a press and its release in bus order; two
        // streams could hand the release over before a repeat of the press.
        let mut signals = proxy
            .inner()
            .receive_all_signals()
            .await
            .map_err(Failure::failed)?;

        let reattach = if bound {
            false
        } else {
            list_shortcuts(&connection, &proxy, &session, phase)
                .await?
                .unwrap_or(false)
        };
        if reattach {
            publish_activation(bus, "portal").await;
            *portal_active = true;
            myna_core::info_log!(
                "trigger",
                "portal shortcut {SHORTCUT_ID:?} is already bound; reattached (preferred {PREFERRED_TRIGGER})"
            );
            listen(
                &mut signals,
                &mut closed,
                &mut portal_gone,
                &session,
                phase,
                poke,
            )
            .await?;
            return Ok(Ended::Bound);
        }

        if binding.phase() == Phase::Idle
            && wait_for_first_use(&mut closed, &mut portal_gone, phase).await? == FirstUse::Ended
        {
            return Ok(Ended::Unbound);
        }
        if binding.phase() == Phase::Shutdown {
            return Err(Failure::Shutdown);
        }
        publish_activation(bus, "portal").await;
        *portal_active = true;
        bind_shortcuts(&connection, &proxy, &session, phase).await?;
        myna_core::info_log!(
            "trigger",
            "portal shortcut {SHORTCUT_ID:?} bound (preferred {PREFERRED_TRIGGER})"
        );
        listen(
            &mut signals,
            &mut closed,
            &mut portal_gone,
            &session,
            phase,
            poke,
        )
        .await?;
        Ok(Ended::Bound)
    }
    .await;
    if outcome.is_err() {
        close_session(&session_proxy).await;
    }
    outcome
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstUse {
    Requested,
    Ended,
}

/// Wait for the first dictation attempt while a quiet session holds no binding.
async fn wait_for_first_use(
    closed: &mut (impl futures_util::Stream + Unpin),
    portal_gone: &mut zbus::fdo::NameOwnerChangedStream,
    phase: &mut watch::Receiver<Phase>,
) -> Result<FirstUse, Failure> {
    loop {
        let mut wake = phase.clone();
        let wake = async move {
            match wake.wait_for(|phase| *phase != Phase::Idle).await {
                Ok(phase) => *phase,
                Err(_) => Phase::Shutdown,
            }
        };
        tokio::select! {
            biased;
            phase = wake => {
                return if phase == Phase::Requested {
                    Ok(FirstUse::Requested)
                } else {
                    Err(Failure::Shutdown)
                };
            }
            _ = closed.next() => {
                myna_core::dbg_log!(
                    "trigger",
                    "the portal closed the quiet shortcut session; opening another"
                );
                return Ok(FirstUse::Ended);
            }
            change = portal_gone.next() => {
                let Some(change) = change else {
                    return Ok(FirstUse::Ended);
                };
                let Ok(args) = change.args() else {
                    continue;
                };
                // An appearance is not a loss: the portal may be starting
                // while this quiet session is still valid.
                if args.old_owner().is_none() {
                    continue;
                }
                return Ok(FirstUse::Ended);
            }
        }
    }
}

async fn create_session(
    connection: &Connection,
    proxy: &GlobalShortcutsProxy<'_>,
    phase: &mut watch::Receiver<Phase>,
) -> Result<OwnedObjectPath, Failure> {
    let token = token("sess");
    let expected = request_path(connection, &token);
    let expected_proxy = RequestProxy::builder(connection)
        .path(expected.as_str())
        .map_err(Failure::failed)?
        .build()
        .await
        .map_err(Failure::failed)?;
    let expected_responses = expected_proxy
        .receive_response()
        .await
        .map_err(Failure::failed)?;

    let mut options = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("session_handle_token", Value::from(token.as_str()));
    let handle = proxy
        .create_session(options)
        .await
        .map_err(Failure::failed)?;

    let (request, mut responses) = if handle.as_str() == expected {
        (expected_proxy, expected_responses)
    } else {
        // Old xdg-desktop-portal versions do not derive the handle from the
        // token; subscribe to the handle they returned instead.
        let request = RequestProxy::builder(connection)
            .path(handle.as_str())
            .map_err(Failure::failed)?
            .build()
            .await
            .map_err(Failure::failed)?;
        let responses = request.receive_response().await.map_err(Failure::failed)?;
        (request, responses)
    };
    let response = wait_response(&mut responses, Some(CREATE_TIMEOUT), phase).await;
    let (response, results) = match response {
        Ok(value) => value,
        Err(error) => {
            if matches!(&error, Failure::Shutdown | Failure::Failed(_)) {
                close_request(&request).await;
            }
            return Err(error);
        }
    };
    if response != 0 {
        return Err(Failure::Declined(format!(
            "CreateSession answered {response}"
        )));
    }
    results
        .get("session_handle")
        .and_then(|value| String::try_from(value.clone()).ok())
        .and_then(|value| OwnedObjectPath::try_from(value).ok())
        .ok_or_else(|| Failure::failed("CreateSession returned no session handle"))
}

/// Ask whether this application already has the shortcut bound from a previous
/// session. `Ok(None)` means the portal does not implement `ListShortcuts`.
async fn list_shortcuts(
    connection: &Connection,
    proxy: &GlobalShortcutsProxy<'_>,
    session: &OwnedObjectPath,
    phase: &mut watch::Receiver<Phase>,
) -> Result<Option<bool>, Failure> {
    let token = token("list");
    let expected = request_path(connection, &token);
    let expected_proxy = RequestProxy::builder(connection)
        .path(expected.as_str())
        .map_err(Failure::failed)?
        .build()
        .await
        .map_err(Failure::failed)?;
    let expected_responses = expected_proxy
        .receive_response()
        .await
        .map_err(Failure::failed)?;

    let mut options = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    let handle = match proxy
        .list_shortcuts(ObjectPath::from(session.clone()), options)
        .await
    {
        Ok(handle) => handle,
        Err(error) if is_unknown_method(&error) => {
            myna_core::dbg_log!(
                "trigger",
                "portal has no ListShortcuts; waiting for first use to bind"
            );
            return Ok(None);
        }
        Err(error) => return Err(Failure::failed(error)),
    };

    let (request, mut responses) = if handle.as_str() == expected {
        (expected_proxy, expected_responses)
    } else {
        let request = RequestProxy::builder(connection)
            .path(handle.as_str())
            .map_err(Failure::failed)?
            .build()
            .await
            .map_err(Failure::failed)?;
        let responses = request.receive_response().await.map_err(Failure::failed)?;
        (request, responses)
    };
    let response = wait_response(&mut responses, Some(CREATE_TIMEOUT), phase).await;
    let (response, results) = match response {
        Ok(value) => value,
        Err(error) => {
            if matches!(&error, Failure::Shutdown | Failure::Failed(_)) {
                close_request(&request).await;
            }
            return Err(error);
        }
    };
    if response != 0 {
        myna_core::dbg_log!(
            "trigger",
            "ListShortcuts answered {response}; waiting for first use to bind"
        );
        return Ok(None);
    }
    Ok(Some(has_shortcut(&results)))
}

fn has_shortcut(results: &HashMap<String, OwnedValue>) -> bool {
    let Some(value) = results.get("shortcuts") else {
        return false;
    };
    let Ok(shortcuts) = Vec::<(String, HashMap<String, OwnedValue>)>::try_from(value.clone())
    else {
        return false;
    };
    shortcuts.iter().any(|(id, _)| id == SHORTCUT_ID)
}

fn is_unknown_method(error: &zbus::Error) -> bool {
    if let zbus::Error::MethodError(name, _, _) = error {
        return name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod";
    }
    matches!(error, zbus::Error::FDO(error) if matches!(**error, zbus::fdo::Error::UnknownMethod(_)))
}

async fn bind_shortcuts(
    connection: &Connection,
    proxy: &GlobalShortcutsProxy<'_>,
    session: &OwnedObjectPath,
    phase: &mut watch::Receiver<Phase>,
) -> Result<(), Failure> {
    let token = token("bind");
    let expected = request_path(connection, &token);
    let expected_proxy = RequestProxy::builder(connection)
        .path(expected.as_str())
        .map_err(Failure::failed)?
        .build()
        .await
        .map_err(Failure::failed)?;
    let expected_responses = expected_proxy
        .receive_response()
        .await
        .map_err(Failure::failed)?;

    let mut properties = HashMap::new();
    properties.insert("description", Value::from(DESCRIPTION));
    properties.insert("preferred_trigger", Value::from(PREFERRED_TRIGGER));
    let shortcuts = vec![(SHORTCUT_ID.to_string(), properties)];
    let mut options = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    let handle = proxy
        .bind_shortcuts(ObjectPath::from(session.clone()), shortcuts, "", options)
        .await
        .map_err(Failure::failed)?;

    let (request, mut responses) = if handle.as_str() == expected {
        (expected_proxy, expected_responses)
    } else {
        // Subscribe to the handle an old portal returned.
        let request = RequestProxy::builder(connection)
            .path(handle.as_str())
            .map_err(Failure::failed)?
            .build()
            .await
            .map_err(Failure::failed)?;
        let responses = request.receive_response().await.map_err(Failure::failed)?;
        (request, responses)
    };

    // The dialog may stay open until the user confirms it, so no timeout; a
    // daemon shutdown cancels it by closing the pending Request.
    match wait_response(&mut responses, None, phase).await {
        Ok((0, _)) => Ok(()),
        Ok((1, _)) => Err(Failure::Declined(
            "the desktop's shortcut dialog was cancelled".into(),
        )),
        Ok((other, _)) => Err(Failure::Declined(format!(
            "the desktop refused the shortcut (response {other})"
        ))),
        Err(Failure::Shutdown) => {
            close_request(&request).await;
            Err(Failure::Shutdown)
        }
        Err(error) => {
            if matches!(&error, Failure::Failed(_)) {
                close_request(&request).await;
            }
            Err(error)
        }
    }
}

/// Subscribe to a request handle and wait for its `Response`.
async fn next_response(
    responses: &mut ResponseStream,
    timeout: Option<Duration>,
) -> Result<(u32, HashMap<String, OwnedValue>), Failure> {
    let next = async {
        responses
            .next()
            .await
            .ok_or_else(|| Failure::failed("the portal closed the request without a response"))
    };
    let signal = match timeout {
        Some(timeout) => tokio::time::timeout(timeout, next)
            .await
            .map_err(|error| {
                Failure::failed(format!("the portal did not answer the request: {error}"))
            })??,
        None => next.await?,
    };
    let args = signal.args().map_err(Failure::failed)?;
    Ok((args.response, args.results.clone()))
}

/// Wait for a request response, aborting on daemon shutdown so the caller can
/// close the pending request.
async fn wait_response(
    responses: &mut ResponseStream,
    timeout: Option<Duration>,
    phase: &mut watch::Receiver<Phase>,
) -> Result<(u32, HashMap<String, OwnedValue>), Failure> {
    tokio::select! {
        biased;
        _ = shutdown_signalled(phase.clone()) => Err(Failure::Shutdown),
        response = next_response(responses, timeout) => response,
    }
}

async fn shutdown_signalled(mut phase: watch::Receiver<Phase>) {
    match phase.wait_for(|phase| *phase == Phase::Shutdown).await {
        Ok(_) => myna_core::dbg_log!("trigger", "closing a portal request at shutdown"),
        Err(_) => myna_core::dbg_log!("trigger", "portal binding control dropped; stopping"),
    }
}

async fn build_session_proxy<'c>(
    connection: &'c Connection,
    session: &'c OwnedObjectPath,
) -> zbus::Result<PortalSessionProxy<'c>> {
    PortalSessionProxy::builder(connection)
        .path(session.as_str())?
        .build()
        .await
}

/// Close a session by its object path, without needing a typed proxy (cleanup
/// when building `PortalSessionProxy` itself failed).
async fn close_session_path(connection: &Connection, session: &OwnedObjectPath) {
    let close = connection.call_method(
        Some(PORTAL_NAME),
        session.as_str(),
        Some("org.freedesktop.portal.Session"),
        "Close",
        &(),
    );
    match tokio::time::timeout(CLOSE_TIMEOUT, close).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            myna_core::dbg_log!("trigger", "closing portal session failed: {error}")
        }
        Err(_) => myna_core::dbg_log!("trigger", "closing portal session timed out"),
    }
}

async fn close_request(request: &RequestProxy<'_>) {
    match tokio::time::timeout(CLOSE_TIMEOUT, request.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => myna_core::dbg_log!("trigger", "closing portal request failed: {error}"),
        Err(_) => myna_core::dbg_log!("trigger", "closing portal request timed out"),
    }
}

async fn close_session(session: &PortalSessionProxy<'_>) {
    match tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => myna_core::dbg_log!("trigger", "closing portal session failed: {error}"),
        Err(_) => myna_core::dbg_log!("trigger", "closing portal session timed out"),
    }
}

/// Turn portal signals into pokes for one bound session.
///
/// The session ends in three ways, and each must leave this attempt so the
/// caller binds a fresh one: the portal closes it (`Session.Closed`), the
/// portal's bus name goes away (its owner is the session), or the streams end
/// with the bus connection. Only `Closed` is invisible to a subscription on
/// the portal's own proxy: it is a signal on the returned session object.
async fn listen(
    signals: &mut zbus::proxy::SignalStream<'_>,
    closed: &mut (impl futures_util::Stream + Unpin),
    portal_gone: &mut zbus::fdo::NameOwnerChangedStream,
    session: &OwnedObjectPath,
    phase: &mut watch::Receiver<Phase>,
    poke: &Poke,
) -> Result<(), Failure> {
    let mut presses = Presses::default();
    loop {
        tokio::select! {
            biased;
            _ = shutdown_signalled(phase.clone()) => return Err(Failure::Shutdown),
            message = signals.next() => {
                let Some(message) = message else {
                    return Ok(());
                };
                let header = message.header();
                if header.interface().map(|name| name.as_str())
                    != Some("org.freedesktop.portal.GlobalShortcuts")
                {
                    continue;
                }
                let Some(member) = header.member() else {
                    continue;
                };
                let member = member.as_str();
                if member != "Activated" && member != "Deactivated" {
                    continue;
                }
                let (session_handle, shortcut_id, _timestamp, _options): (
                    OwnedObjectPath,
                    String,
                    u64,
                    HashMap<String, OwnedValue>,
                ) = message.body().deserialize().map_err(Failure::failed)?;
                if session_handle.as_str() != session.as_str() || shortcut_id != SHORTCUT_ID {
                    continue;
                }
                if member == "Activated" {
                    if presses.activated() {
                        poke.poke();
                    }
                } else {
                    presses.released();
                }
            }
            _ = closed.next() => {
                myna_core::info_log!(
                    "trigger",
                    "the portal closed the shortcut session; binding it again"
                );
                return Ok(());
            }
            change = portal_gone.next() => {
                let Some(change) = change else {
                    return Ok(());
                };
                let Ok(args) = change.args() else {
                    continue;
                };
                // An appearance is not a loss: the portal may return while an
                // attempt is already binding a fresh session. A session we
                // hold belonged to an owner that has now gone or been
                // replaced, so that ends the attempt.
                if args.old_owner().is_none() {
                    continue;
                }
                myna_core::info_log!(
                    "trigger",
                    "the portal left the bus; binding the shortcut again"
                );
                return Ok(());
            }
        }
    }
}

/// The request path the portal derives from the caller's unique name and the
/// `handle_token`; subscribing before the call avoids the response race.
fn request_path(connection: &Connection, token: &str) -> String {
    let sender = connection
        .unique_name()
        .map(|name| name.as_str().to_owned())
        .unwrap_or_default();
    request_path_for(&sender, token)
}

fn request_path_for(sender: &str, token: &str) -> String {
    let sender = sender.strip_prefix(':').unwrap_or(sender).replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

/// A per-process token valid as one object-path element.
fn token(what: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("myna_{}_{next}_{what}", std::process::id())
}

async fn publish_activation(bus: &Option<SharedBus>, value: &str) {
    if let Some(bus) = bus {
        bus.lock()
            .await
            .set_property("Activation", PropertyValue::Str(value.to_owned()))
            .await;
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.portal.GlobalShortcuts",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait GlobalShortcuts {
    fn create_session(&self, options: HashMap<&str, Value<'_>>) -> zbus::Result<OwnedObjectPath>;
    fn bind_shortcuts(
        &self,
        session_handle: ObjectPath<'_>,
        shortcuts: Vec<(String, HashMap<&str, Value<'_>>)>,
        parent_window: &str,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;
    fn list_shortcuts(
        &self,
        session_handle: ObjectPath<'_>,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;

    #[zbus(signal)]
    fn activated(
        &self,
        session_handle: OwnedObjectPath,
        shortcut_id: String,
        timestamp: u64,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn deactivated(
        &self,
        session_handle: OwnedObjectPath,
        shortcut_id: String,
        timestamp: u64,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.portal.Request",
    default_service = "org.freedesktop.portal.Desktop"
)]
trait Request {
    fn close(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn response(&self, response: u32, results: HashMap<String, OwnedValue>) -> zbus::Result<()>;
}

/// The session object the portal returns from `CreateSession`. The portal
/// closes it when the binding is withdrawn (the user removes it in the
/// desktop's settings, the desktop ends the session, or the portal restarts).
#[zbus::proxy(
    interface = "org.freedesktop.portal.Session",
    default_service = "org.freedesktop.portal.Desktop"
)]
trait PortalSession {
    fn close(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn closed(&self) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_paths_follow_the_portal_sender_rule() {
        assert_eq!(
            request_path_for(":1.42", "myna_7_req"),
            "/org/freedesktop/portal/desktop/request/1_42/myna_7_req"
        );
        assert_eq!(
            request_path_for("1.42", "token"),
            "/org/freedesktop/portal/desktop/request/1_42/token"
        );
    }

    #[test]
    fn one_poke_per_physical_press() {
        let mut presses = Presses::default();
        assert!(presses.activated());
        assert!(!presses.activated(), "a held key toggled twice");
        assert!(!presses.activated());
        presses.released();
        assert!(presses.activated(), "the next press was ignored");
    }

    #[test]
    fn tokens_are_object_path_elements() {
        for _ in 0..10 {
            let token = token("req");
            assert!(
                token
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
                "{token}"
            );
        }
    }

    #[test]
    fn binding_requests_once_and_never_leaves_shutdown() {
        let binding = Binding::new();
        assert_eq!(binding.phase(), Phase::Idle);
        binding.request();
        assert_eq!(binding.phase(), Phase::Requested);
        binding.request();
        assert_eq!(binding.phase(), Phase::Requested);
        binding.shutdown();
        assert_eq!(binding.phase(), Phase::Shutdown);
        binding.request();
        assert_eq!(binding.phase(), Phase::Shutdown);
    }

    #[test]
    fn listed_shortcuts_are_read_from_the_response() {
        let mut props = HashMap::<String, Value<'_>>::new();
        props.insert("description".into(), Value::from(DESCRIPTION));
        let shortcuts = vec![(SHORTCUT_ID.to_string(), props)];
        let mut results = HashMap::new();
        results.insert(
            "shortcuts".to_owned(),
            OwnedValue::try_from(Value::from(shortcuts)).expect("a shortcut array"),
        );
        assert!(has_shortcut(&results));
        assert!(!has_shortcut(&HashMap::new()));
    }
}
