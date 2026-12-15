//! Client for `myna-diarization-v1` providers over Unix WebSocket.
//!
//! Discovers a connected `MYNA_ROLE=diarization` provider (or
//! `MYNA_DIARIZATION_SOCKET`), streams the same 16 kHz mono S16LE PCM sent to
//! the speech backend, and returns timestamped speaker turns.

use std::path::{Path, PathBuf};

use futures_util::{SinkExt, StreamExt};
use myna_core::diarization::{ClientMessage, DiarizationMode, ServerMessage, SpeakerTurn};
use myna_core::{AudioFormat, AudioSource, CaptureHealthStream, CaptureStream};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// Wraps an [`AudioSource`] and non-blockingly tees each PCM chunk's bytes to
/// a live diarization session without ever stalling speech capture.
#[derive(Debug)]
pub struct TeeAudioSource<S> {
    inner: S,
    tee: mpsc::Sender<Vec<u8>>,
}

impl<S> TeeAudioSource<S> {
    pub fn new(inner: S, tee: mpsc::Sender<Vec<u8>>) -> Self {
        Self { inner, tee }
    }
}

impl<S: AudioSource> AudioSource for TeeAudioSource<S> {
    fn format(&self) -> AudioFormat {
        self.inner.format()
    }

    fn health(&self) -> CaptureHealthStream {
        self.inner.health()
    }

    fn capture(self: Box<Self>) -> CaptureStream {
        let TeeAudioSource { inner, tee } = *self;
        Box::new(inner)
            .capture()
            .map(move |item| {
                if let Ok(chunk) = &item {
                    if let Err(e) = tee.try_send(chunk.data.to_vec()) {
                        myna_core::dbg_log!("diarization", "live tee dropped a chunk: {e}");
                    }
                }
                item
            })
            .boxed()
    }
}

/// Environment override for the diarization provider Unix socket (dev/E2E).
pub const ENV_SOCKET: &str = "MYNA_DIARIZATION_SOCKET";

/// Audio chunk size sent per WebSocket binary frame in offline mode (1 s = 32 KB).
const OFFLINE_CHUNK_BYTES: usize = 32_000;

/// Find a diarization provider Unix socket: `MYNA_DIARIZATION_SOCKET` first,
/// then any `<backend_dir>/*/provider.env` declaring `MYNA_ROLE=diarization`.
pub fn discover_socket(backend_dir: Option<&Path>) -> Option<PathBuf> {
    if let Ok(path) = std::env::var(ENV_SOCKET) {
        let p = PathBuf::from(path);
        if p.exists() {
            return Some(p);
        }
    }
    let dir = backend_dir?;
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let env_path = entry.path().join("provider.env");
        let Ok(body) = std::fs::read_to_string(&env_path) else {
            continue;
        };
        let mut role = None;
        let mut unix_socket = None;
        let mut abs_socket = None;
        for line in body.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim();
                let v = v.trim().trim_matches('"').trim_matches('\'');
                match k {
                    "MYNA_ROLE" => role = Some(v.to_owned()),
                    "UNIX_SOCKET" => unix_socket = Some(entry.path().join(v)),
                    "MYNA_SOCKET" => abs_socket = Some(PathBuf::from(v)),
                    _ => {}
                }
            }
        }
        if role.as_deref() == Some("diarization") {
            let candidate = unix_socket.or(abs_socket);
            if let Some(sock) = candidate.filter(|s| s.exists()) {
                return Some(sock);
            }
        }
    }
    None
}

/// Run an offline diarization pass on `pcm` (16 kHz mono S16LE) against the
/// provider at `socket_path`.
pub async fn run_offline(socket_path: &Path, pcm: &[u8]) -> Result<Vec<SpeakerTurn>, String> {
    let stream = UnixStream::connect(socket_path)
        .await
        .map_err(|e| format!("diarization connect {}: {e}", socket_path.display()))?;
    let (mut ws, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
        .await
        .map_err(|e| format!("diarization handshake: {e}"))?;

    let start = serde_json::to_string(&ClientMessage::SessionStart {
        mode: DiarizationMode::Offline,
        sample_rate_hz: 16_000,
    })
    .map_err(|e| e.to_string())?;
    ws.send(Message::text(start))
        .await
        .map_err(|e| format!("diarization send start: {e}"))?;

    // Wait for session.ready.
    let ready = ws
        .next()
        .await
        .ok_or_else(|| "diarization closed before session.ready".to_owned())?
        .map_err(|e| format!("diarization read ready: {e}"))?;
    match ready {
        Message::Text(txt) => match serde_json::from_str::<ServerMessage>(&txt) {
            Ok(ServerMessage::SessionReady { .. }) => {}
            Ok(ServerMessage::Error { code, message }) => {
                return Err(format!("diarization error ({code}): {message}"));
            }
            Ok(other) => return Err(format!("unexpected diarization frame: {other:?}")),
            Err(e) => return Err(format!("bad diarization ready JSON: {e}")),
        },
        Message::Binary(_)
        | Message::Ping(_)
        | Message::Pong(_)
        | Message::Close(_)
        | Message::Frame(_) => return Err("diarization sent non-text ready frame".to_owned()),
    }

    for chunk in pcm.chunks(OFFLINE_CHUNK_BYTES) {
        ws.send(Message::binary(chunk.to_vec()))
            .await
            .map_err(|e| format!("diarization send audio: {e}"))?;
    }

    let commit = serde_json::to_string(&ClientMessage::AudioCommit).map_err(|e| e.to_string())?;
    ws.send(Message::text(commit))
        .await
        .map_err(|e| format!("diarization send commit: {e}"))?;

    while let Some(frame) = ws.next().await {
        let msg = frame.map_err(|e| format!("diarization read: {e}"))?;
        if let Message::Text(txt) = msg {
            match serde_json::from_str::<ServerMessage>(&txt) {
                Ok(ServerMessage::Done { turns }) => return Ok(turns),
                Ok(ServerMessage::Turns { .. }) => {}
                Ok(ServerMessage::Error { code, message }) => {
                    return Err(format!("diarization error ({code}): {message}"));
                }
                Ok(_) => {}
                Err(e) => return Err(format!("bad diarization JSON: {e}")),
            }
        }
    }
    Err("diarization closed before done".to_owned())
}

/// Handle to a live streaming diarization session (`DiarizationMode::Live`).
#[derive(Debug)]
pub struct LiveDiarizer {
    pub audio_tx: mpsc::Sender<Vec<u8>>,
    pub turns_rx: mpsc::Receiver<Vec<SpeakerTurn>>,
}

/// Open a live streaming diarization session at `socket_path`. Dropping
/// `audio_tx` commits and closes the session, letting the provider drop its
/// in-memory speaker state.
pub async fn open_live(socket_path: &Path) -> Result<LiveDiarizer, String> {
    let stream = UnixStream::connect(socket_path)
        .await
        .map_err(|e| format!("diarization connect {}: {e}", socket_path.display()))?;
    let (mut ws, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
        .await
        .map_err(|e| format!("diarization handshake: {e}"))?;

    let start = serde_json::to_string(&ClientMessage::SessionStart {
        mode: DiarizationMode::Live,
        sample_rate_hz: 16_000,
    })
    .map_err(|e| e.to_string())?;
    ws.send(Message::text(start))
        .await
        .map_err(|e| format!("diarization send start: {e}"))?;

    let ready = ws
        .next()
        .await
        .ok_or_else(|| "diarization closed before session.ready".to_owned())?
        .map_err(|e| format!("diarization read ready: {e}"))?;
    if let Message::Text(txt) = ready {
        match serde_json::from_str::<ServerMessage>(&txt) {
            Ok(ServerMessage::SessionReady { .. }) => {}
            Ok(ServerMessage::Error { code, message }) => {
                return Err(format!("diarization error ({code}): {message}"));
            }
            _ => return Err("unexpected diarization ready frame".to_owned()),
        }
    }

    let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<u8>>(32);
    let (turns_tx, turns_rx) = mpsc::channel::<Vec<SpeakerTurn>>(32);
    let (mut sink, mut source) = ws.split();

    tokio::spawn(async move {
        let send_task = async {
            while let Some(pcm) = audio_rx.recv().await {
                if sink.send(Message::binary(pcm)).await.is_err() {
                    break;
                }
            }
            if let Ok(commit) = serde_json::to_string(&ClientMessage::AudioCommit) {
                if let Err(e) = sink.send(Message::text(commit)).await {
                    myna_core::dbg_log!("diarization", "audio commit not sent: {e}");
                }
            }
        };
        let recv_task = async {
            while let Some(Ok(msg)) = source.next().await {
                if let Message::Text(txt) = msg {
                    match serde_json::from_str::<ServerMessage>(&txt) {
                        Ok(ServerMessage::Turns { turns }) => {
                            if turns_tx.send(turns).await.is_err() {
                                break;
                            }
                        }
                        Ok(ServerMessage::Done { turns }) => {
                            if turns_tx.send(turns).await.is_err() {
                                myna_core::dbg_log!("diarization", "final turns had no reader");
                            }
                            break;
                        }
                        Ok(ServerMessage::Error { .. }) => break,
                        Ok(
                            ServerMessage::Capabilities { .. } | ServerMessage::SessionReady { .. },
                        )
                        | Err(_) => {}
                    }
                }
            }
        };
        tokio::join!(send_task, recv_task);
    });

    Ok(LiveDiarizer { audio_tx, turns_rx })
}
