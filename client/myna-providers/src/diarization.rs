//! Client for `myna-diarization-v1` providers over Unix WebSocket.
//!
//! Discovers a connected `ROLE=diarization` provider (or
//! `MYNA_DIARIZATION_SOCKET`), streams the same 16 kHz mono S16LE PCM sent to
//! the speech backend, and returns timestamped speaker turns.

use std::path::{Path, PathBuf};

use futures_util::{SinkExt, StreamExt};
use myna_core::Segment;
use myna_core::diarization::{
    ClientMessage, DiarizationMode, ServerMessage, SpeakerTranscript, SpeakerTurn, attribute_words,
    build_speaker_transcript,
};
use myna_core::{AudioFormat, AudioSource, CaptureHealthStream, CaptureStream};
use myna_orchestrator::backend::share::{self, ProviderDirs};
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
/// then the first `ROLE=diarization` provider under `dirs`.
pub fn discover_socket(dirs: Option<&ProviderDirs>) -> Option<PathBuf> {
    if let Ok(path) = std::env::var(ENV_SOCKET) {
        let p = PathBuf::from(path);
        if p.exists() {
            return Some(p);
        }
    }
    share::diarization_providers(dirs?)
        .into_iter()
        .next()
        .map(|provider| provider.socket)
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

/// Who said what, from the speech model's word times and a diarization pass
/// over the audio it heard.
#[derive(Debug, PartialEq, Eq)]
pub struct Labelled {
    /// The transcript with a label before each speaker's turn; unlabelled
    /// when only one voice was heard.
    pub text: String,
    pub transcript: SpeakerTranscript,
}

/// Label `words` by asking the provider at `socket_path` for the speaker
/// turns of `pcm` (16 kHz mono S16LE). None when it heard no speaker.
pub async fn label(
    socket_path: &Path,
    pcm: &[u8],
    words: &[Segment],
) -> Result<Option<Labelled>, String> {
    let turns = run_offline(socket_path, pcm).await?;
    if turns.is_empty() {
        return Ok(None);
    }
    let transcript = build_speaker_transcript(&attribute_words(words, &turns));
    Ok(Some(Labelled {
        text: transcript.render(&std::collections::HashMap::new()),
        transcript,
    }))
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    /// A provider that answers an offline session with `turns`, and the
    /// number of PCM bytes it was sent.
    fn provider(
        tag: &str,
        turns: Vec<SpeakerTurn>,
    ) -> (PathBuf, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let dir = std::env::temp_dir().join(format!("myna-diar-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let received = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&received);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    Message::Text(text) => match serde_json::from_str::<ClientMessage>(&text) {
                        Ok(ClientMessage::SessionStart { .. }) => {
                            let ready = serde_json::to_string(&ServerMessage::SessionReady {
                                protocol: "myna-diarization-v1".into(),
                                mode: DiarizationMode::Offline,
                            })
                            .unwrap();
                            ws.send(Message::text(ready)).await.unwrap();
                        }
                        Ok(ClientMessage::AudioCommit) => {
                            let done = serde_json::to_string(&ServerMessage::Done {
                                turns: turns.clone(),
                            })
                            .unwrap();
                            ws.send(Message::text(done)).await.unwrap();
                        }
                        _ => {}
                    },
                    Message::Binary(pcm) => {
                        counted.fetch_add(pcm.len(), std::sync::atomic::Ordering::SeqCst);
                    }
                    Message::Ping(_) | Message::Pong(_) | Message::Close(_) | Message::Frame(_) => {
                    }
                }
            }
        });
        (path, received)
    }

    fn word(start: f64, end: f64, text: &str) -> Segment {
        Segment {
            start,
            end,
            text: text.into(),
            score: None,
        }
    }

    fn turn(start: f64, end: f64, speaker: u32) -> SpeakerTurn {
        SpeakerTurn {
            start,
            end,
            speaker,
        }
    }

    #[tokio::test]
    async fn two_voices_label_the_words_and_the_audio_reaches_the_provider() {
        let (socket, received) = provider("two", vec![turn(0.0, 1.0, 0), turn(1.0, 2.0, 1)]);
        let words = [
            word(0.1, 0.4, "Hello"),
            word(0.5, 0.9, "there."),
            word(1.1, 1.5, "Hi"),
            word(1.6, 1.9, "back."),
        ];
        let pcm = vec![0_u8; 70_000];
        let labelled = label(&socket, &pcm, &words).await.unwrap().unwrap();
        assert_eq!(labelled.transcript.speakers.len(), 2);
        assert!(labelled.text.contains("Speaker 1"), "{}", labelled.text);
        assert!(labelled.text.contains("Hi back."), "{}", labelled.text);
        assert_eq!(
            received.load(std::sync::atomic::Ordering::SeqCst),
            70_000,
            "sent in chunks, all of it"
        );
    }

    #[tokio::test]
    async fn no_speaker_heard_labels_nothing() {
        let (socket, _) = provider("none", Vec::new());
        assert_eq!(label(&socket, &[0; 100], &[]).await, Ok(None));
    }

    #[tokio::test]
    async fn a_provider_that_is_not_there_is_an_error_not_a_hang() {
        let gone = std::env::temp_dir().join("myna-diar-gone.sock");
        assert!(label(&gone, &[0; 100], &[]).await.is_err());
    }

    #[test]
    fn a_connected_diarization_provider_is_found_under_the_directory() {
        let dir = std::env::temp_dir().join(format!("myna-diar-find-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let share = dir.join("provider");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(
            share.join("provider.env"),
            "SNAP_NAME=myna-diarization\nUNIX_SOCKET=d.sock\nROLE=diarization\n",
        )
        .unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(share.join("d.sock")).unwrap();
        let dirs = ProviderDirs::from(dir.clone());
        assert_eq!(discover_socket(Some(&dirs)), Some(share.join("d.sock")));
        assert_eq!(discover_socket(None), None);
    }
}
