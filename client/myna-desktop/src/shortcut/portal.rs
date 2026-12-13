//! `portal` — the dictation shortcut owned by the desktop's
//! `org.freedesktop.portal.GlobalShortcuts` portal.
//!
//! The daemon creates one portal session at startup and binds a single
//! `dictate` shortcut. Each physical press pokes the same
//! [`ControlTrigger`](super::control::ControlTrigger) the control socket
//! feeds, so toggle parity, autorepeat suppression and the controller's
//! `resync`/`discard_pending` behaviour are shared by both paths.
//!
//! The portal is the primary path because it is the only way a confined
//! daemon can own a global key on Wayland: the desktop shows its own
//! confirmation/rebinding dialog, and the binding survives logins. When the
//! portal is unavailable (no backend yet, no session bus yet, or the user
//! cancels), the daemon logs it and leaves the control socket in place;
//! `--install-shortcut` remains the manual fallback.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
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
/// `CreateSession` does not involve a dialog, so it must answer promptly.
const CREATE_TIMEOUT: Duration = Duration::from_secs(15);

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
}

impl Failure {
    fn failed(error: impl std::fmt::Display) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Register the shortcut with the desktop and poke `poke` on every press.
///
/// Never returns on success; a portal session ending (the portal closed it,
/// or restarted) is followed by a fresh bind. A refusal stops the loop and
/// leaves the control socket as the fallback. No error escapes: the daemon's
/// other activation paths must survive a missing or broken portal.
pub async fn serve(poke: Poke, bus: Option<SharedBus>) {
    let mut delay = RETRY_START;
    let mut first = true;
    let mut portal_active = false;
    loop {
        match run_once(&poke, &bus, &mut portal_active).await {
            Ok(()) => {
                myna_core::info_log!(
                    "trigger",
                    "portal session ended; binding the shortcut again"
                );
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
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(RETRY_MAX);
            }
        }
    }
}

/// One portal session: create it, bind the shortcut, then listen.
async fn run_once(
    poke: &Poke,
    bus: &Option<SharedBus>,
    portal_active: &mut bool,
) -> Result<(), Failure> {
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
    let session = create_session(&connection, &proxy).await?;
    // The portal can withdraw the binding by closing the session. Subscribe
    // before binding, so a Closed during the dialog cannot be missed.
    let session_proxy = PortalSessionProxy::builder(&connection)
        .path(session.as_str())
        .map_err(Failure::failed)?
        .build()
        .await
        .map_err(Failure::failed)?;
    let mut closed = session_proxy
        .receive_closed()
        .await
        .map_err(Failure::failed)?;
    // Subscribe before binding: the user can press the shortcut as soon as
    // they confirm the dialog, before the response reaches us. One stream for
    // both signals keeps a press and its release in bus order; two streams
    // could hand the release over before a repeat of the press.
    let mut signals = proxy
        .inner()
        .receive_all_signals()
        .await
        .map_err(Failure::failed)?;
    publish_activation(bus, "portal").await;
    *portal_active = true;
    bind_shortcuts(&connection, &proxy, &session).await?;
    myna_core::info_log!(
        "trigger",
        "portal shortcut {SHORTCUT_ID:?} bound (preferred {PREFERRED_TRIGGER})"
    );
    listen(&mut signals, &mut closed, &mut portal_gone, &session, poke).await
}

async fn create_session(
    connection: &Connection,
    proxy: &GlobalShortcutsProxy<'_>,
) -> Result<OwnedObjectPath, Failure> {
    let token = token("sess");
    let expected = request_path(connection, &token);
    let request = RequestProxy::builder(connection)
        .path(expected.as_str())
        .map_err(Failure::failed)?
        .build()
        .await
        .map_err(Failure::failed)?;
    let mut responses = request.receive_response().await.map_err(Failure::failed)?;

    let mut options = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("session_handle_token", Value::from(token.as_str()));
    let handle = proxy
        .create_session(options)
        .await
        .map_err(Failure::failed)?;

    let (response, results) = if handle.as_str() == expected {
        next_response(&mut responses, Some(CREATE_TIMEOUT)).await?
    } else {
        // Old xdg-desktop-portal versions do not derive the handle from the
        // token; subscribe to the handle they returned instead.
        next_response_at(connection, handle.as_str(), Some(CREATE_TIMEOUT)).await?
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

async fn bind_shortcuts(
    connection: &Connection,
    proxy: &GlobalShortcutsProxy<'_>,
    session: &OwnedObjectPath,
) -> Result<(), Failure> {
    let token = token("bind");
    let expected = request_path(connection, &token);
    let request = RequestProxy::builder(connection)
        .path(expected.as_str())
        .map_err(Failure::failed)?
        .build()
        .await
        .map_err(Failure::failed)?;
    let mut responses = request.receive_response().await.map_err(Failure::failed)?;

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

    // The dialog may stay open until the user confirms it, so no timeout.
    let (response, _results) = if handle.as_str() == expected {
        next_response(&mut responses, None).await?
    } else {
        next_response_at(connection, handle.as_str(), None).await?
    };
    match response {
        0 => Ok(()),
        1 => Err(Failure::Declined(
            "the desktop's shortcut dialog was cancelled".into(),
        )),
        other => Err(Failure::Declined(format!(
            "the desktop refused the shortcut (response {other})"
        ))),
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
    poke: &Poke,
) -> Result<(), Failure> {
    let mut presses = Presses::default();
    loop {
        tokio::select! {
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

/// Subscribe to a request handle and wait for its `Response`.
async fn next_response_at(
    connection: &Connection,
    path: &str,
    timeout: Option<Duration>,
) -> Result<(u32, HashMap<String, OwnedValue>), Failure> {
    let request = RequestProxy::builder(connection)
        .path(path)
        .map_err(Failure::failed)?
        .build()
        .await
        .map_err(Failure::failed)?;
    let mut responses = request.receive_response().await.map_err(Failure::failed)?;
    next_response(&mut responses, timeout).await
}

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
}
