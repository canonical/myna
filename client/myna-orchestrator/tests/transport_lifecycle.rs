//! Capture and transport lifecycle through the real socket transports: a
//! scripted capture source, `run_dictation`, a `WsUnix*Backend` and an
//! in-process WebSocket server on a Unix socket whose behaviour each test
//! scripts (stays loading, stops reading, errors while congested).
//!
//! Waits are bounded: a hang fails the test instead of stalling the suite.

#![expect(clippy::panic, reason = "integration test helpers")]
#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use myna_audio::{CaptureSource, ScriptedBackend, Step};
use myna_core::{
    AudioFormat, AudioSource, CaptureHealth, ErrorData, PHASE_PREPARING, PHASE_READY, PcmChunk,
    Progress, SessionConfig, TranscriptionEvent, TranscriptionFinal,
};
use myna_orchestrator::{
    BACKEND_PROGRESS_TIMEOUT, BackendClient, BackendError, BackendHandle, CollectingSink, Failure,
    OrchestratorControl, OrchestratorEvent, OrchestratorInput, SessionOutcome, WsUnixBackend,
    WsUnixIe115Backend, run_dictation, run_session,
};
use serde_json::{Value, json};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const BOUND: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug)]
enum Dialect {
    Internal,
    Ie115,
}

const DIALECTS: [Dialect; 2] = [Dialect::Internal, Dialect::Ie115];

struct Server {
    listener: UnixListener,
    path: PathBuf,
    dialect: Dialect,
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(std::fs::remove_file(&self.path));
    }
}

impl Server {
    fn bind(dialect: Dialect) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "myna-transport-{}-{}.sock",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        drop(std::fs::remove_file(&path));
        let listener = UnixListener::bind(&path).unwrap();
        Self {
            listener,
            path,
            dialect,
        }
    }

    /// Accept one client and answer its opening frame.
    async fn accept(&self) -> Conn {
        self.try_accept().await.expect("the client opens a session")
    }

    /// Like [`Server::accept`], but `None` when the client gives up first.
    async fn try_accept(&self) -> Option<Conn> {
        let (stream, _) = self.listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.ok()?;
        let mut conn = Conn {
            ws,
            dialect: self.dialect,
        };
        // Both dialects open with one text frame (`session.start` or
        // `session.update`); only the internal one is acknowledged.
        let Some(Ok(Message::Text(_))) = conn.ws.next().await else {
            return None;
        };
        if let Dialect::Internal = self.dialect {
            conn.send_json(json!({"type": "session.created", "protocol_version": "1"}))
                .await;
        }
        Some(conn)
    }

    async fn open(&self) -> BackendHandle {
        let config = SessionConfig::default();
        match self.dialect {
            Dialect::Internal => WsUnixBackend::new(&self.path).open_session(config).await,
            Dialect::Ie115 => {
                WsUnixIe115Backend::new(&self.path)
                    .open_session(config)
                    .await
            }
        }
        .expect("the session opens")
    }

    async fn session(
        &self,
        inputs: mpsc::Receiver<OrchestratorInput>,
        control: mpsc::Receiver<OrchestratorControl>,
        outputs: mpsc::Sender<OrchestratorEvent>,
    ) -> Result<SessionOutcome, BackendError> {
        let config = SessionConfig::default();
        match self.dialect {
            Dialect::Internal => {
                let backend = WsUnixBackend::new(&self.path);
                run_session(&backend, config, inputs, control, outputs).await
            }
            Dialect::Ie115 => {
                let backend = WsUnixIe115Backend::new(&self.path);
                run_session(&backend, config, inputs, control, outputs).await
            }
        }
    }

    async fn run(
        &self,
        source: CaptureSource,
        sink: &mut CollectingSink,
    ) -> Result<SessionOutcome, BackendError> {
        match self.dialect {
            Dialect::Internal => {
                let backend = WsUnixBackend::new(&self.path);
                run_dictation(&backend, SessionConfig::default(), source, sink).await
            }
            Dialect::Ie115 => {
                let backend = WsUnixIe115Backend::new(&self.path);
                run_dictation(&backend, SessionConfig::default(), source, sink).await
            }
        }
    }
}

/// What a server read off one connection until the client closed it.
#[derive(Debug, Default)]
struct Received {
    audio_bytes: usize,
    finished: bool,
    close_frame: bool,
}

struct Conn {
    ws: WebSocketStream<UnixStream>,
    dialect: Dialect,
}

impl Conn {
    /// Send a frame. A client that already left is the test's to judge, by
    /// its outcome.
    async fn send_json(&mut self, value: Value) {
        drop(self.ws.send(Message::text(value.to_string())).await);
    }

    async fn send_event(&mut self, event: TranscriptionEvent) {
        let frame = match (self.dialect, &event) {
            (Dialect::Internal, _) => event.to_wire(),
            (Dialect::Ie115, TranscriptionEvent::Progress(p)) => {
                let state = if p.phase == PHASE_PREPARING {
                    "loading"
                } else {
                    "ready"
                };
                json!({"type": "status", "state": state})
            }
            (Dialect::Ie115, TranscriptionEvent::Error(e)) => {
                json!({"type": "error", "error": {"code": e.code, "message": e.message}})
            }
            (Dialect::Ie115, TranscriptionEvent::Done(d)) => json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "item_id": "i1", "content_index": 0, "transcript": d.text
            }),
            (Dialect::Ie115, other) => panic!("unscripted IE115 event {other:?}"),
        };
        self.send_json(frame).await;
    }

    async fn loading(&mut self) {
        self.send_event(TranscriptionEvent::Progress(Progress::phase(
            PHASE_PREPARING,
        )))
        .await;
    }

    async fn ready(&mut self) {
        self.send_event(TranscriptionEvent::Progress(Progress::phase(PHASE_READY)))
            .await;
    }

    async fn error(&mut self, code: &str) {
        self.send_event(TranscriptionEvent::Error(ErrorData {
            code: code.into(),
            message: "the server gave up".into(),
        }))
        .await;
    }

    async fn done(&mut self, text: &str) {
        self.send_event(TranscriptionEvent::Done(TranscriptionFinal {
            text: text.into(),
            ..Default::default()
        }))
        .await;
    }

    /// Read until the client closes the connection or `until_finish` sees
    /// the end-of-audio frame.
    async fn read(&mut self, until_finish: bool) -> Received {
        let mut received = Received::default();
        while let Some(Ok(message)) = self.ws.next().await {
            match message {
                Message::Binary(data) => received.audio_bytes += data.len(),
                Message::Text(text) => {
                    let value: Value = serde_json::from_str(&text).unwrap();
                    let kind = value["type"].as_str().unwrap_or_default();
                    if kind == "session.finish" || kind == "input_audio_buffer.commit" {
                        received.finished = true;
                        if until_finish {
                            return received;
                        }
                    }
                }
                Message::Close(_) => {
                    received.close_frame = true;
                    break;
                }
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
            }
        }
        received
    }

    /// Wait until the client is stuck mid-write: part of an audio frame
    /// larger than its socket can ever queue has arrived unread, so the rest
    /// cannot follow until this end reads.
    async fn await_client_blocked(&self) {
        let fd = self.ws.get_ref().as_raw_fd();
        while queued_bytes(fd) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// Bytes waiting in a socket's receive queue.
fn queued_bytes(fd: RawFd) -> usize {
    let mut queued: libc::c_int = 0;
    #[expect(
        unsafe_code,
        reason = "query socket receive queue depth via FIONREAD ioctl"
    )]
    // SAFETY: FIONREAD writes one int through the pointer on a valid fd.
    let rc = unsafe { libc::ioctl(fd, libc::FIONREAD, &mut queued) };
    assert_eq!(rc, 0, "FIONREAD failed");
    usize::try_from(queued).unwrap()
}

/// The send buffer a fresh Unix stream socket gets. A writer blocks once its
/// unread bytes reach about this much, so no larger frame fits in one go.
fn socket_send_buffer() -> usize {
    let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut size: libc::c_int = 0;
    let mut len = libc::socklen_t::try_from(size_of::<libc::c_int>()).unwrap();
    #[expect(
        unsafe_code,
        reason = "query socket send buffer size via getsockopt(2)"
    )]
    // SAFETY: SO_SNDBUF writes one int of `len` bytes on a valid fd.
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            std::ptr::from_mut(&mut size).cast(),
            &raw mut len,
        )
    };
    assert_eq!(rc, 0, "SO_SNDBUF failed");
    usize::try_from(size).unwrap()
}

fn source(backend: ScriptedBackend) -> CaptureSource {
    CaptureSource::builder(AudioFormat::default())
        .backend(Box::new(backend))
        .build()
}

/// A microphone that delivers two chunks at once, then stays open. Each chunk
/// is several socket buffers long, so a server that stops reading leaves the
/// client blocked inside its first audio write.
fn congesting_mic() -> (CaptureSource, Arc<AtomicBool>) {
    let format = AudioFormat::default();
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "test socket buffer size to f64 seconds"
    )]
    let bytes = (4 * socket_send_buffer()) as f64;
    let chunk = Duration::from_secs_f64(bytes / f64::from(format.bytes_per_second()));
    let backend = ScriptedBackend::new(vec![
        Step::Silence(chunk * 2),
        Step::Wait(Duration::from_secs(600)),
    ]);
    let finished = backend.finished();
    let mic = CaptureSource::builder(format)
        .chunk(chunk)
        .backend(Box::new(backend))
        .build();
    (mic, finished)
}

/// A microphone that delivers one second of audio, then stays open.
fn open_mic() -> (CaptureSource, Arc<AtomicBool>) {
    let backend = ScriptedBackend::new(vec![
        Step::Silence(Duration::from_secs(1)),
        Step::Wait(Duration::from_secs(600)),
    ]);
    let finished = backend.finished();
    (source(backend), finished)
}

async fn bounded<F: Future>(what: &str, future: F) -> F::Output {
    tokio::time::timeout(BOUND, future)
        .await
        .unwrap_or_else(|_| panic!("{what} did not happen within {BOUND:?}"))
}

fn failed_with(outcome: Result<SessionOutcome, BackendError>) -> (String, Failure) {
    match outcome {
        Ok(SessionOutcome::Failed { code, failure }) => (code, failure),
        other => panic!("expected a failed session, got {other:?}"),
    }
}

#[tokio::test]
async fn microphone_open_failure_is_reported_while_the_backend_is_loading() {
    for dialect in DIALECTS {
        let server = Server::bind(dialect);
        let mic = source(ScriptedBackend::unavailable("no microphone here"));
        let mut sink = CollectingSink::default();
        // The client may give up before the session is even open.
        let serve = async {
            let Some(mut conn) = server.try_accept().await else {
                return Received::default();
            };
            conn.loading().await;
            conn.read(false).await
        };
        let (outcome, received) = bounded(
            "the open failure surfacing",
            futures_util::future::join(server.run(mic, &mut sink), serve),
        )
        .await;
        let (code, failure) = failed_with(outcome);
        let message = &failure.detail;
        assert_eq!(code, "capture_failed", "{dialect:?}");
        assert_eq!(failure.headline, "Microphone unavailable", "{dialect:?}");
        assert!(
            message.contains("no microphone here"),
            "{dialect:?}: {message}"
        );
        assert_eq!(received.audio_bytes, 0, "{dialect:?}");
    }
}

#[tokio::test]
async fn capture_overload_before_ready_is_salvaged_once_the_backend_is_ready() {
    // The buffer overflows while the model is still loading. The overload is
    // visible before a byte has drained (the server waits for it on health
    // alone), the second of audio it did hold is still sent and finished once
    // the backend is ready, and the lost audio is the session's failure.
    for dialect in DIALECTS {
        let server = Server::bind(dialect);
        let mic = CaptureSource::builder(AudioFormat::default())
            .ring_depth(Duration::from_secs(1))
            .backend(Box::new(ScriptedBackend::new(vec![
                Step::Silence(Duration::from_secs(3)),
                Step::Wait(Duration::from_secs(600)),
            ])))
            .build();
        let mut health = mic.health();
        let mut sink = CollectingSink::default();
        let serve = async {
            let mut conn = server.accept().await;
            conn.loading().await;
            loop {
                match health.next().await {
                    Some(CaptureHealth::Faulted(_)) => break,
                    Some(_) => {}
                    None => panic!("{dialect:?}: capture ended without the overload"),
                }
            }
            conn.ready().await;
            let received = conn.read(true).await;
            conn.done("what survived").await;
            received
        };
        let (outcome, received) = bounded(
            "the overload being salvaged",
            futures_util::future::join(server.run(mic, &mut sink), serve),
        )
        .await;
        let (code, failure) = failed_with(outcome);
        let message = &failure.detail;
        assert_eq!(code, "capture_failed", "{dialect:?}");
        assert_eq!(failure.headline, "Some audio lost", "{dialect:?}");
        assert!(message.contains("overflow"), "{dialect:?}: {message}");
        assert!(message.contains("audio was lost"), "{dialect:?}: {message}");
        assert_eq!(
            received.audio_bytes, 32_000,
            "{dialect:?}: the audio the buffer held must still be transcribed"
        );
        assert!(
            received.finished,
            "{dialect:?}: the utterance never finished"
        );
        assert_eq!(
            sink.done().as_deref(),
            Some("what survived"),
            "{dialect:?}: the salvaged transcript never reached the sink"
        );
    }
}

#[tokio::test]
async fn backend_error_is_seen_while_outbound_audio_is_backpressured() {
    for dialect in DIALECTS {
        let server = Server::bind(dialect);
        let (mic, _) = congesting_mic();
        let mut sink = CollectingSink::default();
        let serve = async {
            let mut conn = server.accept().await;
            conn.ready().await;
            conn.await_client_blocked().await;
            conn.error("server_stalled").await;
            conn
        };
        let (outcome, _conn) = bounded(
            "the error surfacing under backpressure",
            futures_util::future::join(server.run(mic, &mut sink), serve),
        )
        .await;
        assert_eq!(failed_with(outcome).0, "server_stalled", "{dialect:?}");
    }
}

#[tokio::test]
async fn an_error_sent_just_before_the_server_hangs_up_outlives_the_failed_write() {
    for dialect in DIALECTS {
        let server = Server::bind(dialect);
        let (mic, _) = congesting_mic();
        let mut sink = CollectingSink::default();
        let serve = async {
            let mut conn = server.accept().await;
            conn.ready().await;
            conn.await_client_blocked().await;
            conn.error("server_stalled").await;
            // Hanging up with audio unread fails the client's pending write.
            drop(conn);
        };
        let (outcome, ()) = bounded(
            "the error surfacing after the hang-up",
            futures_util::future::join(server.run(mic, &mut sink), serve),
        )
        .await;
        assert_eq!(failed_with(outcome).0, "server_stalled", "{dialect:?}");
    }
}

/// Finalize an utterance against a server that sends `frame` once a fifth of
/// the progress deadline for ten fifths, then its transcript. Needs a paused
/// clock: returns the outcome and how long the *client's* session lasted,
/// which is the only clock that says anything about its deadline.
async fn finalize_while_the_server_sends(
    dialect: Dialect,
    frame: Message,
) -> (Result<SessionOutcome, BackendError>, Duration) {
    let server = Server::bind(dialect);
    let (audio, inputs) = mpsc::channel(4);
    let (_control, control) = mpsc::channel(4);
    let (outputs, mut shown) = mpsc::channel(64);
    tokio::spawn(async move { while shown.recv().await.is_some() {} });
    let chunk = PcmChunk::new(vec![0; 3200], AudioFormat::default());
    audio.send(OrchestratorInput::Audio(chunk)).await.unwrap();
    audio.send(OrchestratorInput::EndOfAudio).await.unwrap();
    let client = async {
        let started = Instant::now();
        let outcome = server.session(inputs, control, outputs).await;
        (outcome, started.elapsed())
    };
    // The paused clock jumps to the next timer whenever the runtime waits,
    // even on socket I/O, so the server keeps a sleep armed ahead of the
    // deadline at every point the client waits on it.
    let serve = async {
        let mut conn = server.accept().await;
        conn.ready().await;
        for _ in 0..10 {
            tokio::time::sleep(BACKEND_PROGRESS_TIMEOUT / 5).await;
            drop(conn.ws.send(frame.clone()).await);
        }
        conn.done("ok").await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    let ((outcome, took), ()) = futures_util::future::join(client, serve).await;
    (outcome, took)
}

#[tokio::test(start_paused = true)]
async fn frames_that_decode_to_no_event_keep_a_long_finalize_alive() {
    for dialect in DIALECTS {
        let frame = Message::text(json!({"type": "session.updated", "session": {}}).to_string());
        let (outcome, took) = finalize_while_the_server_sends(dialect, frame).await;
        assert!(
            matches!(outcome, Ok(SessionOutcome::Completed { .. })),
            "{dialect:?}: {outcome:?}"
        );
        assert!(
            took >= 2 * BACKEND_PROGRESS_TIMEOUT,
            "{dialect:?}: the session ended after {took:?}, inside its own deadline"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn keepalive_pings_do_not_hold_off_the_progress_deadline() {
    for dialect in DIALECTS {
        let frame = Message::Ping(Vec::new().into());
        let (outcome, _) = finalize_while_the_server_sends(dialect, frame).await;
        assert_eq!(
            failed_with(outcome).0,
            "backend_unresponsive",
            "{dialect:?}"
        );
    }
}

/// Drop the runner once `ready_to_drop` resolves, then require the capture
/// device released and the connection closed.
async fn dropping_the_runner_releases_everything(dialect: Dialect, backend_ready: bool) {
    let server = Server::bind(dialect);
    let (mic, finished) = if backend_ready {
        congesting_mic()
    } else {
        open_mic()
    };
    let mut health = mic.health();
    let mut sink = CollectingSink::default();
    let mut run = Box::pin(server.run(mic, &mut sink));

    let mut conn = tokio::select! {
        outcome = &mut run => panic!("{dialect:?}: session ended early: {outcome:?}"),
        conn = bounded("the session opening", async {
            let mut conn = server.accept().await;
            if backend_ready {
                conn.ready().await;
                conn.await_client_blocked().await;
            } else {
                conn.loading().await;
                while health.next().await != Some(CaptureHealth::Capturing) {}
            }
            conn
        }) => conn,
    };
    drop(run);

    bounded("the connection closing", conn.read(false)).await;
    bounded("the capture device being released", async {
        while health.next().await.is_some() {}
    })
    .await;
    assert!(finished.load(Ordering::Acquire), "{dialect:?}");
}

#[tokio::test]
async fn dropping_the_runner_before_ready_releases_capture_and_connection() {
    for dialect in DIALECTS {
        dropping_the_runner_releases_everything(dialect, false).await;
    }
}

#[tokio::test]
async fn dropping_the_runner_under_backpressure_releases_capture_and_connection() {
    for dialect in DIALECTS {
        dropping_the_runner_releases_everything(dialect, true).await;
    }
}

#[tokio::test]
async fn release_before_ready_sends_the_whole_prefix_then_finishes() {
    for dialect in DIALECTS {
        let server = Server::bind(dialect);
        // Two seconds of audio, then the capture ends as a release does.
        let backend = ScriptedBackend::new(vec![Step::Silence(Duration::from_secs(2))]);
        let mic = source(backend);
        let mut health = mic.health();
        let mut sink = CollectingSink::default();
        let serve = async {
            let mut conn = server.accept().await;
            conn.loading().await;
            while health.next().await != Some(CaptureHealth::Ended) {}
            conn.ready().await;
            let received = conn.read(true).await;
            conn.done("ok").await;
            received
        };
        let (outcome, received) = bounded(
            "the released utterance completing",
            futures_util::future::join(server.run(mic, &mut sink), serve),
        )
        .await;
        assert!(
            matches!(outcome, Ok(SessionOutcome::Completed { .. })),
            "{dialect:?}: {outcome:?}"
        );
        assert_eq!(received.audio_bytes, 64_000, "{dialect:?}");
        assert!(received.finished, "{dialect:?}");
    }
}

#[tokio::test]
async fn abort_closes_the_connection_while_events_are_still_held() {
    for dialect in DIALECTS {
        let server = Server::bind(dialect);
        let (mut handle, mut conn) =
            futures_util::future::join(server.open(), server.accept()).await;
        handle.sink.abort();
        // Abort is the socket ending, not a close handshake, even with an
        // idle writer that could take a close frame.
        let received = bounded("the connection closing", conn.read(false)).await;
        assert!(!received.close_frame, "{dialect:?}");
        let next = bounded("the event stream ending", handle.events.next()).await;
        assert!(next.is_none(), "{dialect:?}: {next:?}");
    }
}

#[tokio::test]
async fn a_malformed_frame_is_an_error_that_ends_the_events() {
    for dialect in DIALECTS {
        let server = Server::bind(dialect);
        let (mut handle, mut conn) =
            futures_util::future::join(server.open(), server.accept()).await;
        conn.ws.send(Message::text("not json")).await.unwrap();
        let first = bounded("the error", handle.events.next()).await;
        assert!(matches!(first, Some(Err(_))), "{dialect:?}: {first:?}");
        let next = bounded("the event stream ending", handle.events.next()).await;
        assert!(next.is_none(), "{dialect:?}: {next:?}");
    }
}
