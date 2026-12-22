use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::command::CancellationToken;

use super::protocol::{Envelope, parse_envelope, truncate};
use super::{
    MAX_CHUNK_BYTES, MAX_HEADER_BYTES, MAX_RESPONSE_BYTES, SnapdError, SnapdTimeoutContext,
    SnapdTimeouts,
};

#[expect(
    clippy::too_many_arguments,
    reason = "internal HTTP-over-UDS request helper with explicit timeout/cancellation params"
)]
pub(super) fn do_request(
    socket_path: &Path,
    method: &str,
    path: &str,
    body: Option<&str>,
    timeout_context: SnapdTimeoutContext,
    timeouts: &SnapdTimeouts,
    cancellation: &CancellationToken,
    start: Instant,
    deadline: Instant,
) -> Result<String, SnapdError> {
    use std::fmt::Write as _;
    if cancellation.is_cancelled() {
        return Err(SnapdError::Cancelled);
    }
    let now = Instant::now();
    if now >= deadline {
        return Err(SnapdError::Timeout {
            elapsed: start.elapsed(),
            context: timeout_context,
        });
    }
    let call_deadline = (now + timeouts.per_request).min(deadline);

    let mut stream = UnixStream::connect(socket_path).map_err(|error| SnapdError::Transport {
        message: format!("connect {}: {}", socket_path.display(), error),
    })?;
    stream
        .set_read_timeout(Some(remaining(call_deadline, start, timeout_context)?))
        .map_err(|error| transport_err(error, start, timeout_context))?;
    stream
        .set_write_timeout(Some(remaining(call_deadline, start, timeout_context)?))
        .map_err(|error| transport_err(error, start, timeout_context))?;

    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: snapd\r\nAccept: application/json\r\nX-Allow-Interaction: true\r\nConnection: close\r\n"
    );
    if let Some(body) = body {
        let _written = write!(
            request,
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        request.push_str(body);
    } else {
        request.push_str("\r\n");
    }
    stream
        .write_all(request.as_bytes())
        .map_err(|error| transport_err(error, start, timeout_context))?;
    stream
        .flush()
        .map_err(|error| transport_err(error, start, timeout_context))?;

    read_response(
        &mut stream,
        cancellation,
        start,
        call_deadline,
        timeout_context,
    )
}

/// One `read` bounded by `deadline`. A signal (SIGCHLD from a child this
/// process spawned, a SIGCONT) interrupts a socket read that has a timeout
/// even under `SA_RESTART`; that is not snapd's doing, so it is retried.
fn read_some(
    stream: &mut UnixStream,
    scratch: &mut [u8],
    start: Instant,
    deadline: Instant,
    context: SnapdTimeoutContext,
    cancellation: &CancellationToken,
) -> Result<usize, SnapdError> {
    loop {
        if cancellation.is_cancelled() {
            return Err(SnapdError::Cancelled);
        }
        // Short slices, so a wait on snapd's polkit prompt (minutes) ends
        // when the user cancels.
        let slice = remaining(deadline, start, context)?.min(CANCEL_POLL);
        stream
            .set_read_timeout(Some(slice))
            .map_err(|error| transport_err(error, start, context))?;
        match stream.read(scratch) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                ) => {}
            other => return other.map_err(|error| transport_err(error, start, context)),
        }
    }
}

/// How long a read waits before it looks at the cancellation again.
const CANCEL_POLL: Duration = Duration::from_millis(100);

#[expect(
    clippy::needless_pass_by_value,
    reason = "used as io::Result::map_err adapter"
)]
fn transport_err(error: io::Error, start: Instant, context: SnapdTimeoutContext) -> SnapdError {
    if error.kind() == io::ErrorKind::WouldBlock || error.kind() == io::ErrorKind::TimedOut {
        SnapdError::Timeout {
            elapsed: start.elapsed(),
            context,
        }
    } else {
        SnapdError::Transport {
            message: error.to_string(),
        }
    }
}

fn remaining(
    deadline: Instant,
    start: Instant,
    context: SnapdTimeoutContext,
) -> Result<Duration, SnapdError> {
    let now = Instant::now();
    if now >= deadline {
        Err(SnapdError::Timeout {
            elapsed: start.elapsed(),
            context,
        })
    } else {
        Ok(deadline - now)
    }
}

struct ReadContext<'a> {
    cancellation: &'a CancellationToken,
    start: Instant,
    deadline: Instant,
    timeout_context: SnapdTimeoutContext,
}

fn read_response(
    stream: &mut UnixStream,
    cancellation: &CancellationToken,
    start: Instant,
    deadline: Instant,
    timeout_context: SnapdTimeoutContext,
) -> Result<String, SnapdError> {
    let ctx = ReadContext {
        cancellation,
        start,
        deadline,
        timeout_context,
    };
    let mut scratch = [0u8; 8 * 1024];
    let (headers, initial_body) = read_header_block(stream, &mut scratch, &ctx)?;
    let body_bytes = if let Some(len) = headers.content_length {
        read_content_length_body(stream, &mut scratch, initial_body, len, &ctx)?
    } else if headers.chunked {
        read_chunked_body(stream, &mut scratch, initial_body, &ctx)?
    } else {
        read_until_close_body(stream, &mut scratch, initial_body, &ctx)?
    };

    let body_string = String::from_utf8(body_bytes).map_err(|error| SnapdError::Protocol {
        message: format!("body was not valid UTF-8: {error}"),
        body: String::new(),
    })?;

    // Reject any HTTP status outside 2xx that snapd did not accompany with an
    // error-typed envelope. Callers rely on the envelope-type dispatch and
    // this makes HTTP-status and envelope-status handling consistent: a
    // non-2xx response is only accepted when parse_envelope classifies it as
    // Envelope::Error and classify_error maps it.
    if !(200..300).contains(&headers.status_code) {
        return match parse_envelope(&body_string) {
            Ok(Envelope::Error { .. }) => Ok(body_string),
            _ => Err(SnapdError::Snapd {
                status_code: headers.status_code,
                kind: None,
                message: format!(
                    "snapd HTTP {}, body: {}",
                    headers.status_code,
                    truncate(&body_string, 512)
                ),
            }),
        };
    }
    Ok(body_string)
}

fn read_header_block(
    stream: &mut UnixStream,
    scratch: &mut [u8],
    ctx: &ReadContext<'_>,
) -> Result<(Headers, Vec<u8>), SnapdError> {
    let mut buffer = Vec::with_capacity(8 * 1024);
    let header_end = loop {
        if ctx.cancellation.is_cancelled() {
            return Err(SnapdError::Cancelled);
        }
        if Instant::now() >= ctx.deadline {
            return Err(SnapdError::Timeout {
                elapsed: ctx.start.elapsed(),
                context: ctx.timeout_context,
            });
        }
        if let Some(index) = find_double_crlf(&buffer) {
            break index;
        }
        // Header block has its own bound independent of the body cap; a
        // hostile peer cannot exhaust the response budget with header bytes.
        if buffer.len() >= MAX_HEADER_BYTES {
            return Err(SnapdError::Protocol {
                message: format!(
                    "snapd response headers exceeded {MAX_HEADER_BYTES} bytes without a CRLF CRLF terminator"
                ),
                body: String::new(),
            });
        }
        let bytes = read_some(
            stream,
            scratch,
            ctx.start,
            ctx.deadline,
            ctx.timeout_context,
            ctx.cancellation,
        )?;
        if bytes == 0 {
            return Err(SnapdError::Protocol {
                message: "snapd closed the connection before completing headers".to_owned(),
                body: String::from_utf8_lossy(&buffer).into_owned(),
            });
        }
        if let Some(chunk) = scratch.get(..bytes) {
            buffer.extend_from_slice(chunk);
        }
    };
    let header_bytes = buffer.get(..header_end).unwrap_or_default();
    let header_text = std::str::from_utf8(header_bytes).map_err(|error| SnapdError::Protocol {
        message: format!("invalid header bytes: {error}"),
        body: String::new(),
    })?;
    let headers = parse_headers(header_text)?;
    let initial_body = buffer.get(header_end + 4..).unwrap_or_default().to_vec();
    Ok((headers, initial_body))
}

fn read_content_length_body(
    stream: &mut UnixStream,
    scratch: &mut [u8],
    mut body: Vec<u8>,
    len: usize,
    ctx: &ReadContext<'_>,
) -> Result<Vec<u8>, SnapdError> {
    if len > MAX_RESPONSE_BYTES {
        return Err(SnapdError::ResponseTooLarge);
    }
    while body.len() < len {
        if ctx.cancellation.is_cancelled() {
            return Err(SnapdError::Cancelled);
        }
        let bytes = read_some(
            stream,
            scratch,
            ctx.start,
            ctx.deadline,
            ctx.timeout_context,
            ctx.cancellation,
        )?;
        if bytes == 0 {
            return Err(SnapdError::Protocol {
                message: "snapd closed the connection before Content-Length was satisfied"
                    .to_owned(),
                body: String::from_utf8_lossy(&body).into_owned(),
            });
        }
        if body.len() + bytes > MAX_RESPONSE_BYTES {
            return Err(SnapdError::ResponseTooLarge);
        }
        if let Some(chunk) = scratch.get(..bytes) {
            body.extend_from_slice(chunk);
        }
    }
    body.truncate(len);
    Ok(body)
}

fn read_chunked_body(
    stream: &mut UnixStream,
    scratch: &mut [u8],
    mut pending: Vec<u8>,
    ctx: &ReadContext<'_>,
) -> Result<Vec<u8>, SnapdError> {
    let mut body = Vec::new();
    loop {
        match decode_chunked(&mut pending)? {
            ChunkStep::Complete => return Ok(body),
            ChunkStep::NeedMore => {
                if ctx.cancellation.is_cancelled() {
                    return Err(SnapdError::Cancelled);
                }
                if pending.len() >= MAX_CHUNK_BYTES {
                    return Err(SnapdError::ResponseTooLarge);
                }
                let bytes = read_some(
                    stream,
                    scratch,
                    ctx.start,
                    ctx.deadline,
                    ctx.timeout_context,
                    ctx.cancellation,
                )?;
                if bytes == 0 {
                    return Err(SnapdError::Protocol {
                        message: "snapd closed the connection during chunked transfer".to_owned(),
                        body: String::from_utf8_lossy(&pending).into_owned(),
                    });
                }
                if let Some(chunk) = scratch.get(..bytes) {
                    pending.extend_from_slice(chunk);
                }
            }
            ChunkStep::Chunk(chunk) => {
                if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                    return Err(SnapdError::ResponseTooLarge);
                }
                body.extend_from_slice(&chunk);
            }
        }
    }
}

fn read_until_close_body(
    stream: &mut UnixStream,
    scratch: &mut [u8],
    mut body: Vec<u8>,
    ctx: &ReadContext<'_>,
) -> Result<Vec<u8>, SnapdError> {
    // Explicit `Connection: close` guarantees this is well defined for
    // snapd's HTTP/1.1 responses.
    loop {
        if ctx.cancellation.is_cancelled() {
            return Err(SnapdError::Cancelled);
        }
        let bytes = read_some(
            stream,
            scratch,
            ctx.start,
            ctx.deadline,
            ctx.timeout_context,
            ctx.cancellation,
        )?;
        if bytes == 0 {
            return Ok(body);
        }
        if body.len() + bytes > MAX_RESPONSE_BYTES {
            return Err(SnapdError::ResponseTooLarge);
        }
        if let Some(chunk) = scratch.get(..bytes) {
            body.extend_from_slice(chunk);
        }
    }
}

enum ChunkStep {
    Chunk(Vec<u8>),
    NeedMore,
    Complete,
}

fn decode_chunked(buffer: &mut Vec<u8>) -> Result<ChunkStep, SnapdError> {
    let Some(line_end) = find_crlf(buffer) else {
        if buffer.len() > MAX_CHUNK_BYTES {
            return Err(SnapdError::ResponseTooLarge);
        }
        return Ok(ChunkStep::NeedMore);
    };
    let header_bytes = buffer.get(..line_end).unwrap_or_default();
    let header = std::str::from_utf8(header_bytes).map_err(|error| SnapdError::Protocol {
        message: format!("invalid chunk header: {error}"),
        body: String::new(),
    })?;
    let size_str = header.split(';').next().unwrap_or("").trim();
    // usize::from_str_radix accepts a leading '+' — reject non-hex prefixes so
    // a hostile peer cannot use the chunk length parser to smuggle values.
    if size_str.is_empty() || !size_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(SnapdError::Protocol {
            message: format!("invalid chunk length {size_str:?}"),
            body: String::new(),
        });
    }
    let size = usize::from_str_radix(size_str, 16).map_err(|error| SnapdError::Protocol {
        message: format!("invalid chunk length {size_str:?}: {error}"),
        body: String::new(),
    })?;
    if size > MAX_CHUNK_BYTES {
        return Err(SnapdError::ResponseTooLarge);
    }
    let needed = line_end + 2 + size + 2;
    if buffer.len() < needed {
        return Ok(ChunkStep::NeedMore);
    }
    // Every chunk (including the terminating zero chunk) MUST be followed by
    // a CRLF. Reject anything else so no smuggled bytes can bleed into the
    // parsed body.
    let trailer_start = line_end + 2 + size;
    if buffer.get(trailer_start..trailer_start + 2) != Some(b"\r\n".as_slice()) {
        return Err(SnapdError::Protocol {
            message: "chunk not terminated by CRLF".to_owned(),
            body: String::new(),
        });
    }
    if size == 0 {
        // Zero chunk: consume the size line and its terminating CRLF only.
        // Any real trailers between the two CRLFs would need dedicated
        // parsing; snapd never sends them today, so we reject to avoid
        // silently ignoring smuggled headers.
        buffer.drain(..needed);
        Ok(ChunkStep::Complete)
    } else {
        let chunk = buffer
            .get(line_end + 2..trailer_start)
            .unwrap_or_default()
            .to_vec();
        buffer.drain(..needed);
        Ok(ChunkStep::Chunk(chunk))
    }
}

fn find_crlf(buffer: &[u8]) -> Option<usize> {
    buffer.windows(2).position(|w| w == b"\r\n")
}

fn find_double_crlf(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|w| w == b"\r\n\r\n")
}

#[derive(Debug)]
struct Headers {
    status_code: u16,
    content_length: Option<usize>,
    chunked: bool,
}

fn parse_headers(text: &str) -> Result<Headers, SnapdError> {
    let mut lines = text.split("\r\n");
    let status_line = lines.next().ok_or_else(|| SnapdError::Protocol {
        message: "missing HTTP status line".to_owned(),
        body: String::new(),
    })?;
    let status_code = parse_status_line(status_line)?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut saw_transfer_encoding = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            let new_len = parse_content_length(value, line)?;
            if let Some(existing) = content_length
                && existing != new_len
            {
                return Err(SnapdError::Protocol {
                    message: format!("conflicting Content-Length headers: {existing} vs {new_len}"),
                    body: line.to_owned(),
                });
            }
            content_length = Some(new_len);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            saw_transfer_encoding = true;
            parse_transfer_encoding(value, line)?;
            chunked = true;
        }
    }
    // RFC 9112 §6.1 — if both are present, Transfer-Encoding wins and
    // Content-Length must be ignored, but that combination is ambiguous
    // enough that many gateways treat it as a request-smuggling signal. We
    // reject it outright.
    if saw_transfer_encoding && content_length.is_some() {
        return Err(SnapdError::Protocol {
            message: "response declared both Transfer-Encoding and Content-Length".to_owned(),
            body: String::new(),
        });
    }
    Ok(Headers {
        status_code,
        content_length,
        chunked,
    })
}

fn parse_status_line(status_line: &str) -> Result<u16, SnapdError> {
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(SnapdError::Protocol {
            message: format!("unsupported HTTP version: {version}"),
            body: status_line.to_owned(),
        });
    }
    let code_str = parts.next().unwrap_or("");
    code_str.parse().map_err(|err| SnapdError::Protocol {
        message: format!("invalid HTTP status code: {code_str:?}: {err}"),
        body: status_line.to_owned(),
    })
}

/// RFC 9112 §6.3 — reject ambiguous/duplicate `Content-Length`, including a
/// single header carrying a comma-separated list whose values disagree.
fn parse_content_length(value: &str, line: &str) -> Result<usize, SnapdError> {
    let mut agreed: Option<usize> = None;
    for part in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let parsed: usize = part.parse().map_err(|err| SnapdError::Protocol {
            message: format!("invalid Content-Length: {value:?}: {err}"),
            body: line.to_owned(),
        })?;
        match agreed {
            None => agreed = Some(parsed),
            Some(existing) if existing == parsed => {}
            Some(_) => {
                return Err(SnapdError::Protocol {
                    message: format!("conflicting Content-Length values: {value:?}"),
                    body: line.to_owned(),
                });
            }
        }
    }
    agreed.ok_or_else(|| SnapdError::Protocol {
        message: format!("invalid Content-Length: {value:?}"),
        body: line.to_owned(),
    })
}

/// Only bare `chunked` is supported so snapd's framing is unambiguous.
fn parse_transfer_encoding(value: &str, line: &str) -> Result<(), SnapdError> {
    let mut codings = value.split(',').map(str::trim).filter(|s| !s.is_empty());
    let Some(single) = codings.next() else {
        return Err(SnapdError::Protocol {
            message: "empty Transfer-Encoding".to_owned(),
            body: line.to_owned(),
        });
    };
    if codings.next().is_some() || !single.eq_ignore_ascii_case("chunked") {
        return Err(SnapdError::Protocol {
            message: format!("unsupported Transfer-Encoding: {value:?}"),
            body: line.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::protocol::classify_error;
    use super::super::{
        InterfaceAction, is_valid_change_id, is_valid_slot_name, is_valid_snap_name,
    };
    use super::*;

    extern "C" fn ignore_signal(_: libc::c_int) {}

    /// A child exiting delivers SIGCHLD, which interrupts a socket read that
    /// has a timeout even under `SA_RESTART`. That must not fail the request.
    #[test]
    fn a_signal_during_a_read_does_not_fail_it() {
        #[expect(
            unsafe_code,
            reason = "install SIGUSR1 no-op handler via sigaction(2) to test EINTR handling"
        )]
        let mut action: libc::sigaction = {
            // SAFETY: libc::sigaction is plain C data where all-zeros is valid before populating fields.
            unsafe { std::mem::zeroed() }
        };
        #[expect(
            clippy::as_conversions,
            reason = "POSIX sigaction sa_sigaction field takes a function pointer as usize"
        )]
        let handler = ignore_signal as extern "C" fn(libc::c_int) as usize;
        action.sa_sigaction = handler;
        action.sa_flags = libc::SA_RESTART;
        #[expect(unsafe_code, reason = "install SIGUSR1 no-op handler via sigaction(2)")]
        // SAFETY: installs a no-op handler, so SIGUSR1 to this test binary
        // no longer terminates it; nothing else in the binary uses SIGUSR1.
        let installed =
            unsafe { libc::sigaction(libc::SIGUSR1, &raw const action, std::ptr::null_mut()) };
        assert_eq!(installed, 0);
        let (mut reader, mut writer) = UnixStream::pair().unwrap();
        #[expect(unsafe_code, reason = "identify test thread for pthread_kill(3)")]
        // SAFETY: pthread_self has no preconditions.
        let me = unsafe { libc::pthread_self() };
        let poker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            #[expect(
                unsafe_code,
                reason = "deliver SIGUSR1 to test thread via pthread_kill(3)"
            )]
            // SAFETY: `me` is the test thread, alive until it joins us.
            unsafe {
                libc::pthread_kill(me, libc::SIGUSR1)
            };
            std::thread::sleep(Duration::from_millis(100));
            writer.write_all(b"ok").unwrap();
        });
        let start = Instant::now();
        let mut scratch = [0u8; 8];
        let read = read_some(
            &mut reader,
            &mut scratch,
            start,
            start + Duration::from_secs(10),
            SnapdTimeoutContext::Request,
            &CancellationToken::new(),
        );
        poker.join().unwrap();
        assert_eq!(read, Ok(2));
    }

    /// snapd answers a connect only once polkit has: a read that waits on a
    /// prompt nobody answers must end when the user cancels.
    #[test]
    fn a_cancel_ends_a_read_that_waits_on_a_prompt() {
        let (mut reader, _silent) = UnixStream::pair().unwrap();
        let token = CancellationToken::new();
        let canceller = {
            let token = token.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(250));
                token.cancel();
            })
        };
        let start = Instant::now();
        let mut scratch = [0u8; 8];
        let read = read_some(
            &mut reader,
            &mut scratch,
            start,
            start + Duration::from_secs(600),
            SnapdTimeoutContext::Request,
            &token,
        );
        canceller.join().unwrap();
        assert_eq!(read, Err(SnapdError::Cancelled));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn snap_name_validation_matches_grammar() {
        assert!(is_valid_snap_name("myna-parakeet"));
        assert!(is_valid_snap_name("whisper"));
        assert!(is_valid_snap_name("a"));
        assert!(!is_valid_snap_name(""));
        assert!(!is_valid_snap_name("-leading"));
        assert!(!is_valid_snap_name("trailing-"));
        assert!(!is_valid_snap_name("double--hyphen"));
        assert!(!is_valid_snap_name("Upper"));
        assert!(!is_valid_snap_name("has space"));
        assert!(!is_valid_snap_name(&"x".repeat(41)));
    }

    #[test]
    fn interface_action_body_uses_myna_backend_plug_and_typed_slot() {
        let body = InterfaceAction::Connect {
            backend_snap: "myna-parakeet".to_owned(),
            backend_slot: "provider".to_owned(),
        }
        .to_request_body()
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["action"], "connect");
        assert_eq!(value["plugs"][0]["snap"], "myna");
        assert_eq!(value["plugs"][0]["plug"], "backend");
        assert!(value["plugs"][0].get("name").is_none());
        assert_eq!(value["slots"][0]["snap"], "myna-parakeet");
        assert_eq!(value["slots"][0]["slot"], "provider");
        assert!(value["slots"][0].get("name").is_none());
    }

    #[test]
    fn interface_action_body_is_exact_for_a_provider_slot() {
        let body = InterfaceAction::Connect {
            backend_snap: "myna-parakeet".to_owned(),
            backend_slot: "provider".to_owned(),
        }
        .to_request_body()
        .unwrap();
        assert_eq!(
            body,
            r#"{"action":"connect","plugs":[{"snap":"myna","plug":"backend"}],"slots":[{"snap":"myna-parakeet","slot":"provider"}]}"#
        );
    }

    #[test]
    fn interface_action_body_uses_the_recorded_slot_name() {
        let body = InterfaceAction::Disconnect {
            backend_snap: "community-asr".to_owned(),
            backend_slot: "speech".to_owned(),
        }
        .to_request_body()
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["action"], "disconnect");
        assert_eq!(value["slots"][0]["slot"], "speech");
    }

    #[test]
    fn interface_action_rejects_invalid_slot_name() {
        for slot in [
            "",
            "Provider",
            "9provider",
            "-provider",
            "provider-",
            "pro--vider",
            "a:b",
        ] {
            assert!(
                matches!(
                    InterfaceAction::Connect {
                        backend_snap: "myna-parakeet".to_owned(),
                        backend_slot: slot.to_owned(),
                    }
                    .to_request_body(),
                    Err(SnapdError::Transport { .. })
                ),
                "{slot:?} should be rejected"
            );
        }
    }

    #[test]
    fn slot_name_validation_matches_grammar() {
        assert!(is_valid_slot_name("provider"));
        assert!(is_valid_slot_name("a"));
        assert!(is_valid_slot_name("provider-2"));
        assert!(!is_valid_slot_name(""));
        assert!(!is_valid_slot_name("2provider"));
        assert!(!is_valid_slot_name("provider-"));
        assert!(!is_valid_slot_name("pro--vider"));
        assert!(!is_valid_slot_name("pro_vider"));
    }

    #[test]
    fn interface_action_rejects_invalid_snap_name() {
        assert!(matches!(
            InterfaceAction::Connect {
                backend_snap: "bad;name".to_owned(),
                backend_slot: "provider".to_owned(),
            }
            .to_request_body(),
            Err(SnapdError::Transport { .. })
        ));
    }

    #[test]
    fn parse_envelope_supports_sync_async_error() {
        let sync =
            parse_envelope(r#"{"type":"sync","status-code":200,"result":{"ok":true}}"#).unwrap();
        assert!(matches!(sync, Envelope::Sync { .. }));

        let async_env =
            parse_envelope(r#"{"type":"async","status-code":202,"change":"42"}"#).unwrap();
        let Envelope::Async { change_id } = async_env else {
            panic!("expected async");
        };
        assert_eq!(change_id, "42");

        let error =
            parse_envelope(r#"{"type":"error","status-code":401,"result":{"message":"nope","kind":"login-required"}}"#).unwrap();
        let Envelope::Error {
            status_code,
            kind,
            message,
        } = error
        else {
            panic!("expected error");
        };
        assert_eq!(status_code, 401);
        assert_eq!(kind.as_deref(), Some("login-required"));
        assert_eq!(message, "nope");
    }

    #[test]
    fn classify_error_maps_auth_denials() {
        let denied = classify_error(401, None, "access denied".into());
        assert!(matches!(denied, SnapdError::AuthorizationDenied { .. }));
        let forbidden = classify_error(403, None, "forbidden".into());
        assert!(matches!(forbidden, SnapdError::AuthorizationDenied { .. }));
        let generic = classify_error(400, None, "bad".into());
        assert!(matches!(generic, SnapdError::Snapd { .. }));
    }

    #[test]
    fn dismissing_the_authorization_prompt_is_a_cancel() {
        let dismissed = classify_error(403, Some("auth-cancelled".into()), "cancelled".into());
        assert_eq!(dismissed, SnapdError::Cancelled);
    }

    #[test]
    fn parse_headers_reads_status_and_content_length() {
        let headers = parse_headers(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 12",
        )
        .unwrap();
        assert_eq!(headers.status_code, 200);
        assert_eq!(headers.content_length, Some(12));
        assert!(!headers.chunked);
    }

    #[test]
    fn parse_headers_reads_chunked_transfer_encoding() {
        let headers = parse_headers("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked").unwrap();
        assert_eq!(headers.status_code, 200);
        assert!(headers.chunked);
        assert_eq!(headers.content_length, None);
    }

    #[test]
    fn parse_headers_rejects_conflicting_content_length_values_in_one_header() {
        assert!(matches!(
            parse_headers("HTTP/1.1 200 OK\r\nContent-Length: 5, 6"),
            Err(SnapdError::Protocol { .. })
        ));
    }

    #[test]
    fn parse_headers_accepts_agreeing_duplicate_content_length() {
        let headers =
            parse_headers("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 5").unwrap();
        assert_eq!(headers.content_length, Some(5));
    }

    #[test]
    fn parse_headers_rejects_conflicting_duplicate_content_length_headers() {
        assert!(matches!(
            parse_headers("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6"),
            Err(SnapdError::Protocol { .. })
        ));
    }

    #[test]
    fn parse_headers_rejects_unsupported_transfer_encoding() {
        for value in ["gzip", "identity", "chunked, gzip", "gzip, chunked"] {
            let text = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {value}");
            assert!(
                matches!(parse_headers(&text), Err(SnapdError::Protocol { .. })),
                "expected rejection for Transfer-Encoding: {value:?}"
            );
        }
    }

    #[test]
    fn parse_headers_rejects_both_content_length_and_transfer_encoding() {
        assert!(matches!(
            parse_headers("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked"),
            Err(SnapdError::Protocol { .. })
        ));
    }

    #[test]
    fn is_valid_change_id_rejects_paths_and_control_bytes() {
        assert!(is_valid_change_id("42"));
        assert!(is_valid_change_id("Abc-123_xyz"));
        assert!(!is_valid_change_id(""));
        assert!(!is_valid_change_id("../secrets"));
        assert!(!is_valid_change_id("42/interfaces"));
        assert!(!is_valid_change_id("42\r\nX-Injected: yes"));
        assert!(!is_valid_change_id("42?foo=bar"));
        assert!(!is_valid_change_id("has space"));
        assert!(!is_valid_change_id(&"a".repeat(129)));
    }

    #[test]
    fn decode_chunked_rejects_missing_trailing_crlf_after_chunk_data() {
        // "5\r\nhello__" — chunk of length 5, followed by garbage instead of CRLF.
        let mut bytes = Vec::from("5\r\nhelloXY\r\n0\r\n\r\n".as_bytes());
        let outcome = decode_chunked(&mut bytes);
        assert!(matches!(outcome, Err(SnapdError::Protocol { .. })));
    }

    #[test]
    fn decode_chunked_accepts_a_zero_terminated_stream() {
        let mut bytes = Vec::from("5\r\nhello\r\n0\r\n\r\n".as_bytes());
        let first = decode_chunked(&mut bytes).unwrap();
        assert!(matches!(first, ChunkStep::Chunk(ref chunk) if chunk == b"hello"));
        // After draining the first chunk we should see the zero-chunk end.
        // The trailing "\r\n" after the zero chunk is required.
        let second = decode_chunked(&mut bytes).unwrap();
        assert!(matches!(second, ChunkStep::Complete));
    }

    #[test]
    fn decode_chunked_rejects_non_hex_chunk_length() {
        let mut bytes = Vec::from("+5\r\nhello\r\n0\r\n\r\n".as_bytes());
        assert!(matches!(
            decode_chunked(&mut bytes),
            Err(SnapdError::Protocol { .. })
        ));
    }
}
