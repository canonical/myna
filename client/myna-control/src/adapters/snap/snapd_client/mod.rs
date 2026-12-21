//! Direct host snapd REST adapter for backend-switch interface operations.
//!
//! This module speaks HTTP/1.1 over the abstract-free Unix domain socket at
//! `/run/snapd.socket` and only exposes a narrowly typed API for the exact
//! operations required by the active-backend switch:
//!
//! * `POST /v2/interfaces` with a body of the form
//!   `{"action": "connect"|"disconnect", "plugs":[{"snap":"myna","plug":"backend"}],
//!    "slots":[{"snap":<backend>,"slot":<slot>}]}` where `<backend>` is a
//!   validated snap name and `<slot>` the validated slot name discovery
//!   recorded for it.
//! * `GET  /v2/changes/{id}` to poll async changes to completion.
//! * `GET  /v2/changes?select=in-progress` to show what an apply waits on.
//! * `GET  /v2/system-info` to read whether `experimental.user-daemons` is on.
//! * `POST /v2/snaps/{name}` with exactly
//!   `{"action":"install","channel":<INSTALL_CHANNEL>}`, `{name}` a validated
//!   snap name, to install it as `snap install --channel=` does.
//! * `GET  /v2/snaps` and `GET /v2/connections?select=all&interface=content`
//!   to read what is installed and wired, where the `snap` CLI would print
//!   tables whose headers follow the user's language.
//!
//! There is deliberately no way to send an arbitrary path, method, body, or
//! header through this module. Snap names are re-validated against the strict
//! snap-name grammar. The transport sends `X-Allow-Interaction: true` so that
//! snapd can request administrator authorization via polkit when required, and
//! `Connection: close` so that the socket is single-request and the server
//! signals response end cleanly.
//!
//! All blocking Unix-socket I/O runs off the GTK main loop via
//! [`gio::spawn_blocking`] so the UI thread never blocks.

mod client;
mod http;
mod protocol;

use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;

use crate::command::CancellationToken;
use crate::diagnostics::InstalledSnap;
use crate::domain::ContentConnections;
/// Reject any snap name that does not match the standard snap name grammar
/// (`[a-z0-9][a-z0-9-]*[a-z0-9]`, no double hyphens, length 1..=40).
pub fn is_valid_snap_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 40 {
        return false;
    }
    let bytes = name.as_bytes();
    if bytes
        .first()
        .is_none_or(|b| !b.is_ascii_lowercase() && !b.is_ascii_digit())
    {
        return false;
    }
    if bytes.last() == Some(&b'-') {
        return false;
    }
    let mut prev_hyphen = false;
    for &b in bytes {
        match b {
            b'a'..=b'z' | b'0'..=b'9' => prev_hyphen = false,
            b'-' => {
                if prev_hyphen {
                    return false;
                }
                prev_hyphen = true;
            }
            _ => return false,
        }
    }
    true
}

use crate::snap_changes::ChangeInProgress;

pub use self::client::UnixSocketSnapdClient;
pub use self::protocol::INTERFACES;

pub const DEFAULT_SNAPD_SOCKET: &str = "/run/snapd.socket";

/// Maximum HTTP response size we will read from snapd. A desktop with 45
/// snaps answers `/v2/snaps` and `/v2/connections` in about 100 KB.
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Independent bound on the HTTP header block. Snapd headers are tiny; this
/// cap keeps a hostile peer from filling the entire response budget with
/// header bytes before any body has been seen.
pub const MAX_HEADER_BYTES: usize = 32 * 1024;

/// Independent bound on any single chunk in a `Transfer-Encoding: chunked`
/// response. Also caps the size we're willing to read past a chunk header
/// before finding its `\r\n` terminator.
pub const MAX_CHUNK_BYTES: usize = MAX_RESPONSE_BYTES;

/// Fixed plug reference for the myna client. Snapd only ever sees this plug
/// on the myna:backend side of the connection.
pub const MYNA_PLUG_SNAP: &str = "myna";
pub const MYNA_PLUG_NAME: &str = "backend";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapdTimeoutContext {
    Request,
    ChangePolling,
}

impl SnapdTimeoutContext {
    pub fn description(self) -> &'static str {
        match self {
            Self::Request => "snapd request",
            Self::ChangePolling => "snapd change polling",
        }
    }
}

/// Errors that can be returned by the snapd REST client. These map directly to
/// the higher-level [`crate::ports::SystemConfiguratorError`] variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapdError {
    /// Operation was cancelled before or during the request, or the user
    /// dismissed snapd's authorization prompt (`kind: "auth-cancelled"`).
    Cancelled,
    /// Per-request or total timeout expired.
    Timeout {
        /// Duration reported to the caller in the error message.
        elapsed: Duration,
        /// What timed out.
        context: SnapdTimeoutContext,
    },
    /// Transport failure: could not connect, read, or write to the socket.
    Transport { message: String },
    /// The response could not be parsed as a valid snapd envelope.
    Protocol { message: String, body: String },
    /// The response exceeded [`MAX_RESPONSE_BYTES`].
    ResponseTooLarge,
    /// Snapd returned an error envelope (`type: "error"`) or the change
    /// finished with an error.
    Snapd {
        /// HTTP status code returned by snapd.
        status_code: u16,
        /// Optional `kind` field from the snapd error result.
        kind: Option<String>,
        /// The `message` field from the snapd error result.
        message: String,
    },
    /// Polkit or an equivalent authorization mechanism denied the request
    /// (HTTP 401 / 403 or snapd error `kind: "login-required"`).
    AuthorizationDenied {
        status_code: u16,
        kind: Option<String>,
        message: String,
    },
}

/// A blocking snapd worker that panicked, with the panic's message when it
/// has one.
#[expect(
    clippy::needless_pass_by_value,
    reason = "used as join_error / panic payload map_err adapter"
)]
pub(super) fn worker_panicked(payload: Box<dyn std::any::Any + Send>) -> SnapdError {
    let message = payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned());
    SnapdError::Transport {
        message: match message {
            Some(message) => format!("snapd worker panicked: {message}"),
            None => "snapd worker panicked".to_owned(),
        },
    }
}

impl std::fmt::Display for SnapdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("snapd request cancelled"),
            Self::Timeout { elapsed, context } => {
                write!(
                    f,
                    "{} timed out after {}",
                    context.description(),
                    crate::command::duration_text(*elapsed)
                )
            }
            Self::Transport { message } => write!(f, "snapd transport error: {message}"),
            Self::Protocol { message, .. } => write!(f, "snapd protocol error: {message}"),
            Self::ResponseTooLarge => f.write_str("snapd response exceeded size limit"),
            Self::Snapd {
                status_code,
                message,
                ..
            } => write!(f, "snapd rejected request (HTTP {status_code}): {message}"),
            Self::AuthorizationDenied {
                status_code,
                message,
                ..
            } => write!(
                f,
                "snapd authorization denied (HTTP {status_code}): {message}"
            ),
        }
    }
}

impl std::error::Error for SnapdError {}

/// One typed interface action the client is allowed to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InterfaceAction {
    Connect {
        backend_snap: String,
        backend_slot: String,
    },
    Disconnect {
        backend_snap: String,
        backend_slot: String,
    },
}

impl InterfaceAction {
    pub fn backend_snap(&self) -> &str {
        match self {
            Self::Connect { backend_snap, .. } | Self::Disconnect { backend_snap, .. } => {
                backend_snap
            }
        }
    }

    pub fn backend_slot(&self) -> &str {
        match self {
            Self::Connect { backend_slot, .. } | Self::Disconnect { backend_slot, .. } => {
                backend_slot
            }
        }
    }

    pub fn action_str(&self) -> &'static str {
        match self {
            Self::Connect { .. } => "connect",
            Self::Disconnect { .. } => "disconnect",
        }
    }

    /// Validate the action and produce the exact JSON body snapd expects.
    /// Rejects any snap or slot name that does not match snapd's grammar.
    pub fn to_request_body(&self) -> Result<String, SnapdError> {
        let backend = self.backend_snap();
        if !is_valid_snap_name(backend) {
            return Err(SnapdError::Transport {
                message: format!("invalid backend snap name: {backend}"),
            });
        }
        let slot = self.backend_slot();
        if !is_valid_slot_name(slot) {
            return Err(SnapdError::Transport {
                message: format!("invalid backend slot name: {slot}"),
            });
        }
        let request = InterfaceRequest {
            action: self.action_str(),
            plugs: [Plug {
                snap: MYNA_PLUG_SNAP,
                plug: MYNA_PLUG_NAME,
            }],
            slots: [Slot {
                snap: backend,
                slot,
            }],
        };
        serde_json::to_string(&request).map_err(|error| SnapdError::Transport {
            message: format!("could not encode snapd request: {error}"),
        })
    }
}

#[derive(Serialize)]
struct InterfaceRequest<'a> {
    action: &'a str,
    plugs: [Plug<'a>; 1],
    slots: [Slot<'a>; 1],
}

#[derive(Serialize)]
struct Plug<'a> {
    snap: &'a str,
    plug: &'a str,
}

#[derive(Serialize)]
struct Slot<'a> {
    snap: &'a str,
    slot: &'a str,
}

/// snapd's plug/slot name grammar: `^[a-z](?:-?[a-z0-9])*$`.
pub fn is_valid_slot_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_lowercase) || bytes.last() == Some(&b'-') {
        return false;
    }
    !name.contains("--")
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Reject any change identifier that would introduce path segments,
/// alter the request line, or smuggle a header into the URL. snapd's
/// change IDs are opaque tokens; in practice they are short decimal
/// strings, but we deliberately allow the wider ASCII-alphanumeric plus
/// `-_` set to accommodate future formats while still refusing anything
/// that would alter the endpoint. See design note in
/// `config-ui/confinement.md`.
pub fn is_valid_change_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 128 {
        return false;
    }
    id.bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_'))
}

/// A completed successful change reported by snapd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeReport {
    pub change_id: String,
    pub status: String,
}

/// Result of an [`InterfaceAction`] executed against snapd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapdOutcome {
    Sync,
    Async(ChangeReport),
}

/// Timeouts used by [`UnixSocketSnapdClient`].
#[derive(Clone, Copy, Debug)]
pub struct SnapdTimeouts {
    pub per_request: Duration,
    /// How long a write may wait for its answer: snapd answers only once the
    /// user has answered its polkit prompt.
    pub authorization: Duration,
    pub poll_interval: Duration,
    pub total: Duration,
}

impl Default for SnapdTimeouts {
    fn default() -> Self {
        Self {
            per_request: Duration::from_secs(30),
            authorization: Duration::from_secs(10 * 60),
            poll_interval: Duration::from_millis(500),
            total: Duration::from_secs(120),
        }
    }
}

/// Async trait for executing a single validated interface action against snapd.
#[async_trait(?Send)]
pub trait SnapdClient {
    async fn apply_interface_action(
        &self,
        action: InterfaceAction,
        cancellation: CancellationToken,
    ) -> Result<SnapdOutcome, SnapdError>;

    /// The changes snapd has not finished, read as the user.
    async fn changes_in_progress(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, SnapdError> {
        Ok(Vec::new())
    }

    /// The changes snapd remembers, finished ones too, oldest first, read
    /// as the user.
    async fn all_changes(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, SnapdError> {
        Ok(Vec::new())
    }

    /// Ask snapd to abort the unfinished change `change_id`: it undoes what
    /// it did. snapd asks polkit for `manage`, as for the install itself.
    async fn abort_change(
        &self,
        change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<(), SnapdError> {
        Err(SnapdError::Transport {
            message: format!("cannot abort change {change_id} here"),
        })
    }

    /// Whether `experimental.user-daemons` is on, read as the user.
    async fn user_daemons_enabled(
        &self,
        cancellation: CancellationToken,
    ) -> Result<bool, SnapdError>;

    /// Start installing `snap` from the deb's channel; snapd asks polkit
    /// for `manage`. The change it started, none when the snap is already
    /// installed. A curated `snap+component` target adds the component to the
    /// same request, without a second polkit prompt.
    async fn install_snap(
        &self,
        snap: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SnapdError>;

    /// Start installing `components` of the installed `snap`; snapd asks
    /// polkit for `manage`. The change it started, none when they are
    /// installed already.
    async fn install_components(
        &self,
        snap: &str,
        _components: &[String],
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SnapdError> {
        Err(SnapdError::Transport {
            message: format!("cannot install components of {snap} here"),
        })
    }

    /// Start removing the curated add-on `snap`, or with a `component`
    /// only that download; snapd asks polkit for `manage`. The change it
    /// started, none when snapd answered at once.
    async fn remove(
        &self,
        snap: &str,
        _component: Option<&str>,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SnapdError> {
        Err(SnapdError::Transport {
            message: format!("cannot remove {snap} here"),
        })
    }

    /// One change as snapd reports it now, read as the user.
    async fn change(
        &self,
        change_id: &str,
        cancellation: CancellationToken,
    ) -> Result<ChangeInProgress, SnapdError>;
}

/// What Settings reads of snapd to know what is installed and wired, as
/// the user.
#[async_trait(?Send)]
pub trait SnapdReads {
    async fn installed_snaps(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<InstalledSnap>, SnapdError>;

    /// Every content slot, connected or not, with its plugs.
    async fn content_connections(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ContentConnections, SnapdError>;

    /// The snaps whose `network` plug is connected: they can reach the
    /// internet.
    async fn network_snaps(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<std::collections::BTreeSet<String>, SnapdError> {
        Ok(std::collections::BTreeSet::default())
    }
}
