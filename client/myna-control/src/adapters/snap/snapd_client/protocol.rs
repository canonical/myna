use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::activity::Activity;
use crate::adapters::snap::changes::{parse_change, parse_changes};
use crate::command::CancellationToken;

use super::http::do_request;
use super::{
    ChangeReport, InterfaceAction, SnapdError, SnapdOutcome, SnapdTimeoutContext, SnapdTimeouts,
    is_valid_change_id,
};

const CHANGES_IN_PROGRESS: &str = "/v2/changes?select=in-progress";

/// Every change snapd remembers, finished ones too.
pub(super) const CHANGES_ALL: &str = "/v2/changes?select=all";

/// Unlike `/v2/snaps/system/conf`, which answers a user 401, this lists the
/// experimental flags to anyone.
const SYSTEM_INFO: &str = "/v2/system-info";

pub const INTERFACES: &str = "/v2/interfaces";

pub(super) const SNAPS: &str = "/v2/snaps";

/// Unconnected slots too, as `snap connections --all` lists them.
pub(super) const CONTENT_CONNECTIONS: &str = "/v2/connections?select=all&interface=content";

/// An install from the channel the deb was built to install from.
/// What aborts a change: the only action snapd's change endpoint takes.
pub(super) const ABORT_BODY: &str = r#"{"action":"abort"}"#;

pub(super) fn install_body() -> String {
    serde_json::json!({ "action": "install", "channel": crate::adapters::snap::install::INSTALL_CHANNEL })
        .to_string()
}

/// A removal of the snap, or of one component and not the snap.
pub(super) fn removal_body(component: Option<&str>) -> String {
    match component {
        Some(component) => serde_json::json!({ "action": "remove", "components": [component] }),
        None => serde_json::json!({ "action": "remove" }),
    }
    .to_string()
}

/// Default host location of the snapd socket. The value is deliberately a
/// constant, not user configurable, so an attacker cannot redirect the client.
/// One `GET` whose sync `result` decodes as `T`.
pub(super) fn blocking_read<T: serde::de::DeserializeOwned>(
    socket_path: &Path,
    timeouts: SnapdTimeouts,
    path: &str,
    what: &str,
    cancellation: &CancellationToken,
) -> Result<T, SnapdError> {
    let result = blocking_get(socket_path, timeouts, path, what, cancellation)?;
    serde_json::from_value(result.json).map_err(|error| SnapdError::Protocol {
        message: format!("could not parse {what}: {error}"),
        body: result.body,
    })
}

/// A sync `result` and, truncated, the response it came in.
pub(super) struct SyncResult {
    pub(super) json: serde_json::Value,
    pub(super) body: String,
}

pub(super) fn blocking_get(
    socket_path: &Path,
    timeouts: SnapdTimeouts,
    path: &str,
    what: &str,
    cancellation: &CancellationToken,
) -> Result<SyncResult, SnapdError> {
    let start = Instant::now();
    let response = do_request(
        socket_path,
        "GET",
        path,
        None,
        SnapdTimeoutContext::Request,
        &timeouts,
        cancellation,
        start,
        start + timeouts.per_request,
    )?;
    match parse_envelope(&response)? {
        Envelope::Sync { result_json } => Ok(SyncResult {
            json: result_json,
            body: truncate(&response, 512),
        }),
        Envelope::Async { .. } => Err(SnapdError::Protocol {
            message: format!("unexpected async envelope for {what}"),
            body: truncate(&response, 512),
        }),
        Envelope::Error {
            status_code,
            kind,
            message,
        } => Err(classify_error(status_code, kind, message)),
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "blocking worker takes owned CancellationToken moved into spawn_blocking"
)]
pub(super) fn blocking_change(
    socket_path: &Path,
    timeouts: SnapdTimeouts,
    path: &str,
    cancellation: CancellationToken,
) -> Result<Activity, SnapdError> {
    let result = blocking_get(socket_path, timeouts, path, "a change", &cancellation)?;
    parse_change(result.json).map_err(|message| SnapdError::Protocol {
        message: format!("could not parse the change: {message}"),
        body: result.body,
    })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "blocking worker takes owned CancellationToken moved into spawn_blocking"
)]
pub(super) fn blocking_user_daemons_enabled(
    socket_path: &Path,
    timeouts: SnapdTimeouts,
    cancellation: CancellationToken,
) -> Result<bool, SnapdError> {
    let result = blocking_get(
        socket_path,
        timeouts,
        SYSTEM_INFO,
        "the system information",
        &cancellation,
    )?;
    Ok(user_daemons_feature(&result.json))
}

/// A snapd that does not list the flag cannot have it on.
fn user_daemons_feature(system_info: &serde_json::Value) -> bool {
    system_info
        .pointer("/features/user-daemons/enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "blocking worker takes owned CancellationToken moved into spawn_blocking"
)]
pub(super) fn blocking_changes_in_progress(
    socket_path: &Path,
    timeouts: SnapdTimeouts,
    cancellation: CancellationToken,
) -> Result<Vec<Activity>, SnapdError> {
    let result = blocking_get(
        socket_path,
        timeouts,
        CHANGES_IN_PROGRESS,
        "the changes list",
        &cancellation,
    )?;
    parse_changes(result.json).map_err(|message| SnapdError::Protocol {
        message: format!("could not parse the changes list: {message}"),
        body: result.body,
    })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "blocking worker takes owned CancellationToken moved into spawn_blocking"
)]
pub(super) fn blocking_apply_interface_action(
    socket_path: &Path,
    timeouts: SnapdTimeouts,
    action: InterfaceAction,
    cancellation: CancellationToken,
) -> Result<SnapdOutcome, SnapdError> {
    if cancellation.is_cancelled() {
        return Err(SnapdError::Cancelled);
    }
    let body = action.to_request_body()?;
    blocking_write(
        socket_path,
        timeouts,
        "POST",
        INTERFACES,
        &body,
        cancellation,
    )
}

/// What a write started.
pub(super) enum Started {
    Sync,
    Change(String),
}

/// Send one privileged write. snapd answers only once the user has answered
/// its polkit prompt, so the request waits `timeouts.authorization`.
pub(super) fn blocking_start(
    socket_path: &Path,
    timeouts: SnapdTimeouts,
    method: &str,
    path: &str,
    body: &str,
    cancellation: &CancellationToken,
) -> Result<Started, SnapdError> {
    let start = Instant::now();
    let answering = SnapdTimeouts {
        per_request: timeouts.authorization,
        ..timeouts
    };
    let response = do_request(
        socket_path,
        method,
        path,
        Some(body),
        SnapdTimeoutContext::Request,
        &answering,
        cancellation,
        start,
        start + timeouts.authorization,
    )?;
    match parse_envelope(&response)? {
        Envelope::Sync { .. } => Ok(Started::Sync),
        Envelope::Async { change_id } if is_valid_change_id(&change_id) => {
            Ok(Started::Change(change_id))
        }
        Envelope::Async { change_id } => Err(SnapdError::Protocol {
            message: format!("snapd returned an invalid change id: {change_id:?}"),
            body: truncate(&response, 512),
        }),
        Envelope::Error {
            status_code,
            kind,
            message,
        } => Err(classify_error(status_code, kind, message)),
    }
}

/// Send one privileged write and follow its change. The request may wait
/// out the user's polkit prompt; the change then gets the total budget.
#[expect(
    clippy::needless_pass_by_value,
    reason = "blocking worker takes owned CancellationToken moved into spawn_blocking"
)]
pub(super) fn blocking_write(
    socket_path: &Path,
    timeouts: SnapdTimeouts,
    method: &str,
    path: &str,
    body: &str,
    cancellation: CancellationToken,
) -> Result<SnapdOutcome, SnapdError> {
    let start = Instant::now();
    match blocking_start(socket_path, timeouts, method, path, body, &cancellation)? {
        Started::Sync => Ok(SnapdOutcome::Sync),
        Started::Change(change_id) => {
            let answered = Instant::now();
            poll_change(
                socket_path,
                &change_id,
                &timeouts,
                &cancellation,
                start,
                answered + timeouts.total,
            )
            .map(SnapdOutcome::Async)
        }
    }
}

pub(super) fn poll_change(
    socket_path: &Path,
    change_id: &str,
    timeouts: &SnapdTimeouts,
    cancellation: &CancellationToken,
    start: Instant,
    deadline: Instant,
) -> Result<ChangeReport, SnapdError> {
    // Defence in depth: the caller has already validated the change id, but
    // never interpolate an unvalidated one into a request path or header.
    debug_assert!(is_valid_change_id(change_id));
    if !is_valid_change_id(change_id) {
        return Err(SnapdError::Protocol {
            message: format!("refusing to poll invalid change id: {change_id:?}"),
            body: String::new(),
        });
    }
    let path = format!("/v2/changes/{change_id}");
    // The first poll gets a whole request's time: a stall after snapd's
    // answer must not report a timeout on a change nobody asked about.
    let mut ask_until = deadline.max(Instant::now() + timeouts.per_request);
    loop {
        if cancellation.is_cancelled() {
            return Err(SnapdError::Cancelled);
        }
        if Instant::now() >= ask_until {
            return Err(SnapdError::Timeout {
                elapsed: start.elapsed(),
                context: SnapdTimeoutContext::ChangePolling,
            });
        }
        let response = do_request(
            socket_path,
            "GET",
            &path,
            None,
            SnapdTimeoutContext::ChangePolling,
            timeouts,
            cancellation,
            start,
            ask_until,
        )?;
        ask_until = deadline;
        match parse_envelope(&response)? {
            Envelope::Sync { result_json } => {
                let change: ChangeBody =
                    serde_json::from_value(result_json.clone()).map_err(|error| {
                        SnapdError::Protocol {
                            message: format!("could not parse change body: {error}"),
                            body: result_json.to_string(),
                        }
                    })?;
                if change.ready {
                    if let Some(err) = change.err {
                        return Err(SnapdError::Snapd {
                            status_code: 200,
                            kind: Some("change-failed".to_owned()),
                            message: err,
                        });
                    }
                    return Ok(ChangeReport {
                        change_id: change_id.to_owned(),
                        status: change.status,
                    });
                }
            }
            Envelope::Async { .. } => {
                return Err(SnapdError::Protocol {
                    message: "unexpected async envelope while polling change".to_owned(),
                    body: response,
                });
            }
            Envelope::Error {
                status_code,
                kind,
                message,
            } => return Err(classify_error(status_code, kind, message)),
        }
        // Sleep a bounded interval, but respect cancellation and deadline.
        let poll_end = Instant::now() + timeouts.poll_interval;
        while Instant::now() < poll_end {
            if cancellation.is_cancelled() {
                return Err(SnapdError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(25).min(timeouts.poll_interval));
        }
    }
}

#[derive(Deserialize)]
struct ChangeBody {
    ready: bool,
    #[serde(default)]
    status: String,
    #[serde(default)]
    err: Option<String>,
}

/// Snapd HTTP+JSON envelope.
#[derive(Debug)]
pub(super) enum Envelope {
    Sync {
        result_json: serde_json::Value,
    },
    Async {
        change_id: String,
    },
    Error {
        status_code: u16,
        kind: Option<String>,
        message: String,
    },
}

pub(super) fn parse_envelope(body: &str) -> Result<Envelope, SnapdError> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default, rename = "status-code")]
        status_code: Option<u16>,
        #[serde(default)]
        change: Option<String>,
        #[serde(default)]
        result: serde_json::Value,
    }
    let raw: Raw = serde_json::from_str(body).map_err(|error| SnapdError::Protocol {
        message: format!("invalid snapd envelope: {error}"),
        body: truncate(body, 512),
    })?;
    let status_code = raw.status_code.unwrap_or(0);
    match raw.kind.as_str() {
        "sync" => Ok(Envelope::Sync {
            result_json: raw.result,
        }),
        "async" => {
            let change_id = raw.change.ok_or_else(|| SnapdError::Protocol {
                message: "async envelope missing change id".to_owned(),
                body: truncate(body, 512),
            })?;
            Ok(Envelope::Async { change_id })
        }
        "error" => {
            #[derive(Deserialize)]
            struct ErrResult {
                #[serde(default)]
                message: String,
                #[serde(default)]
                kind: Option<String>,
            }
            let details: ErrResult = serde_json::from_value(raw.result).unwrap_or(ErrResult {
                message: "snapd returned an error without a result body".to_owned(),
                kind: None,
            });
            Ok(Envelope::Error {
                status_code,
                kind: details.kind,
                message: if details.message.is_empty() {
                    "snapd returned an error without a message".to_owned()
                } else {
                    details.message
                },
            })
        }
        other => Err(SnapdError::Protocol {
            message: format!("unknown snapd envelope type: {other}"),
            body: truncate(body, 512),
        }),
    }
}

pub(super) fn classify_error(
    status_code: u16,
    kind: Option<String>,
    message: String,
) -> SnapdError {
    if kind.as_deref() == Some("auth-cancelled") {
        return SnapdError::Cancelled;
    }
    let is_auth_kind = matches!(
        kind.as_deref(),
        Some("login-required" | "interactive-required")
    );
    if status_code == 401 || status_code == 403 || is_auth_kind {
        SnapdError::AuthorizationDenied {
            status_code,
            kind,
            message,
        }
    } else {
        SnapdError::Snapd {
            status_code,
            kind,
            message,
        }
    }
}

pub(super) fn truncate(input: &str, max: usize) -> String {
    if input.len() <= max {
        input.to_owned()
    } else {
        let mut cut = max;
        while !input.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}…", input.get(..cut).unwrap_or(input))
    }
}
