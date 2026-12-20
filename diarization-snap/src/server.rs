//! Unix WebSocket server implementing `myna-diarization-v1`.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use tokio::net::{UnixListener, UnixStream};
use tokio_tungstenite::tungstenite::Message;

use crate::engine::{DiarizerFactory, DiarizerSession};
use crate::protocol::{
    ClientMessage, DiarizationMode, MAX_SPEAKERS, PROTOCOL, SAMPLE_RATE_HZ, ServerMessage,
};

/// The default id when neither `--provider-id` nor a snap names one.
const DEFAULT_PROVIDER_ID: &str = "myna-diarization";

/// What `provider.env` says: the neutral keys, and under a snap (`snap_name`
/// set) the identity lines daemons of earlier releases read.
pub fn render_provider_env(
    provider_id: &str,
    snap: Option<(&str, &str)>,
    socket_name: &str,
) -> String {
    let mut body = format!(
        "PROVIDER_ID={provider_id}\nROLE=diarization\nUNIX_SOCKET={socket_name}\nPROTOCOL={PROTOCOL}\n"
    );
    if let Some((name, instance)) = snap {
        body.push_str(&format!(
            "SNAP_NAME={name}\nSNAP_INSTANCE_NAME={instance}\n"
        ));
    }
    body
}

/// Write `provider.env` beside `socket_path` so Myna's daemon discovers this
/// provider. The socket is named relative to the file, so it resolves inside
/// a consumer's mount namespace too. The id is `provider_id`, else the snap's
/// name, else a default.
pub fn write_provider_env(socket_path: &Path, provider_id: Option<&str>) -> std::io::Result<()> {
    if let Some(dir) = socket_path.parent() {
        std::fs::create_dir_all(dir)?;
        let snap_name = std::env::var("SNAP_NAME").ok().filter(|n| !n.is_empty());
        let snap_instance = std::env::var("SNAP_INSTANCE_NAME")
            .ok()
            .filter(|n| !n.is_empty());
        let id = provider_id
            .or(snap_name.as_deref())
            .unwrap_or(DEFAULT_PROVIDER_ID);
        let snap = snap_name
            .as_deref()
            .map(|name| (name, snap_instance.as_deref().unwrap_or(name)));
        let sock_name = socket_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("diarization.sock");
        let tmp = dir.join("provider.env.tmp");
        std::fs::write(&tmp, render_provider_env(id, snap, sock_name))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
        std::fs::rename(tmp, dir.join("provider.env"))?;
    }
    Ok(())
}

/// Bind `socket_path` (replacing any stale socket) and serve connections until
/// `shutdown` resolves.
pub async fn serve_unix<F>(
    socket_path: &Path,
    factory: Arc<dyn DiarizerFactory>,
    shutdown: F,
) -> std::io::Result<()>
where
    F: std::future::Future<Output = ()>,
{
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }
    let listener = UnixListener::bind(socket_path)?;
    // System daemon socket must be connectable by the per-user myna daemon.
    let _ = std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o666));
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let factory = Arc::clone(&factory);
                tokio::spawn(async move {
                    let _ = handle_connection(stream, factory).await;
                });
            }
        }
    }
    let _ = std::fs::remove_file(socket_path);
    Ok(())
}

async fn send_msg<S>(ws: &mut S, msg: &ServerMessage) -> Result<(), String>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let text = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    ws.send(Message::Text(text.into()))
        .await
        .map_err(|e| e.to_string())
}

async fn handle_connection(
    stream: UnixStream,
    factory: Arc<dyn DiarizerFactory>,
) -> Result<(), String> {
    let mut ws = tokio_tungstenite::accept_async(stream)
        .await
        .map_err(|e| e.to_string())?;

    let mut session: Option<Box<dyn DiarizerSession>> = None;

    while let Some(frame) = ws.next().await {
        let msg = match frame {
            Ok(m) => m,
            Err(_) => break,
        };
        match msg {
            Message::Text(text) => {
                let parsed: ClientMessage = match serde_json::from_str(&text) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = send_msg(
                            &mut ws,
                            &ServerMessage::Error {
                                code: "invalid_json".to_owned(),
                                message: e.to_string(),
                            },
                        )
                        .await;
                        break;
                    }
                };
                match parsed {
                    ClientMessage::Capabilities => {
                        send_msg(
                            &mut ws,
                            &ServerMessage::Capabilities {
                                protocol: PROTOCOL.to_owned(),
                                model: factory.model_name().to_owned(),
                                modes: vec![DiarizationMode::Offline, DiarizationMode::Live],
                                sample_rate_hz: SAMPLE_RATE_HZ,
                                max_speakers: MAX_SPEAKERS,
                            },
                        )
                        .await?;
                    }
                    ClientMessage::SessionStart {
                        mode,
                        sample_rate_hz,
                    } => {
                        if sample_rate_hz != SAMPLE_RATE_HZ {
                            send_msg(
                                &mut ws,
                                &ServerMessage::Error {
                                    code: "unsupported_audio_format".to_owned(),
                                    message: format!(
                                        "expected {SAMPLE_RATE_HZ} Hz mono S16LE, got {sample_rate_hz} Hz"
                                    ),
                                },
                            )
                            .await?;
                            break;
                        }
                        match factory.open(mode) {
                            Ok(s) => {
                                session = Some(s);
                                send_msg(
                                    &mut ws,
                                    &ServerMessage::SessionReady {
                                        protocol: PROTOCOL.to_owned(),
                                        mode,
                                    },
                                )
                                .await?;
                            }
                            Err(e) => {
                                send_msg(
                                    &mut ws,
                                    &ServerMessage::Error {
                                        code: "engine_error".to_owned(),
                                        message: e,
                                    },
                                )
                                .await?;
                                break;
                            }
                        }
                    }
                    ClientMessage::AudioCommit => {
                        let Some(mut active) = session.take() else {
                            send_msg(
                                &mut ws,
                                &ServerMessage::Error {
                                    code: "no_session".to_owned(),
                                    message: "audio.commit before session.start".to_owned(),
                                },
                            )
                            .await?;
                            break;
                        };
                        let res = tokio::task::spawn_blocking(move || active.finish())
                            .await
                            .map_err(|e| e.to_string())?;
                        match res {
                            Ok(turns) => {
                                send_msg(&mut ws, &ServerMessage::Done { turns }).await?;
                            }
                            Err(e) => {
                                send_msg(
                                    &mut ws,
                                    &ServerMessage::Error {
                                        code: "inference_failed".to_owned(),
                                        message: e,
                                    },
                                )
                                .await?;
                                break;
                            }
                        }
                    }
                }
            }
            Message::Binary(bytes) => {
                let Some(mut active) = session.take() else {
                    send_msg(
                        &mut ws,
                        &ServerMessage::Error {
                            code: "no_session".to_owned(),
                            message: "audio before session.start".to_owned(),
                        },
                    )
                    .await?;
                    break;
                };
                let chunk = bytes.to_vec();
                let (active, res) = tokio::task::spawn_blocking(move || {
                    let r = active.feed_pcm_s16le(&chunk);
                    (active, r)
                })
                .await
                .map_err(|e| e.to_string())?;
                session = Some(active);
                match res {
                    Ok(turns) => {
                        if !turns.is_empty() {
                            send_msg(&mut ws, &ServerMessage::Turns { turns }).await?;
                        }
                    }
                    Err(e) => {
                        send_msg(
                            &mut ws,
                            &ServerMessage::Error {
                                code: "inference_failed".to_owned(),
                                message: e,
                            },
                        )
                        .await?;
                        break;
                    }
                }
            }
            Message::Close(_) => break,
            Message::Ping(p) => {
                let _ = ws.send(Message::Pong(p)).await;
            }
            _ => {}
        }
    }
    // `session` drops here, resetting any in-memory speaker state immediately.
    drop(session);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{SpeakerTurn, WINDOW_EDGE_MERGE_GAP_S, merge_adjacent_turns};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::oneshot;

    struct FakeFactory {
        dropped: Arc<AtomicUsize>,
    }

    struct FakeSession {
        mode: DiarizationMode,
        bytes_seen: usize,
        dropped: Arc<AtomicUsize>,
    }

    impl Drop for FakeSession {
        fn drop(&mut self) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl DiarizerSession for FakeSession {
        fn feed_pcm_s16le(&mut self, bytes: &[u8]) -> Result<Vec<SpeakerTurn>, String> {
            self.bytes_seen += bytes.len();
            if self.mode == DiarizationMode::Live {
                // Simulate two split window-edge turns merged together.
                let turns = merge_adjacent_turns(
                    vec![
                        SpeakerTurn {
                            start: 0.0,
                            end: 1.04,
                            speaker: 0,
                        },
                        SpeakerTurn {
                            start: 1.04,
                            end: 2.08,
                            speaker: 0,
                        },
                    ],
                    WINDOW_EDGE_MERGE_GAP_S,
                );
                Ok(turns)
            } else {
                Ok(Vec::new())
            }
        }

        fn finish(&mut self) -> Result<Vec<SpeakerTurn>, String> {
            let dur = (self.bytes_seen / 2) as f64 / SAMPLE_RATE_HZ as f64;
            Ok(vec![
                SpeakerTurn {
                    start: 0.0,
                    end: dur * 0.5,
                    speaker: 0,
                },
                SpeakerTurn {
                    start: dur * 0.5,
                    end: dur,
                    speaker: 1,
                },
            ])
        }
    }

    impl DiarizerFactory for FakeFactory {
        fn model_name(&self) -> &str {
            "fake-diarizer"
        }

        fn open(&self, mode: DiarizationMode) -> Result<Box<dyn DiarizerSession>, String> {
            Ok(Box::new(FakeSession {
                mode,
                bytes_seen: 0,
                dropped: Arc::clone(&self.dropped),
            }))
        }
    }

    #[tokio::test]
    async fn capabilities_offline_live_and_state_drop() {
        let dir = std::env::temp_dir().join(format!("myna-diar-test-{}", std::process::id()));
        let sock = dir.join("diar.sock");
        let dropped = Arc::new(AtomicUsize::new(0));
        let factory: Arc<dyn DiarizerFactory> = Arc::new(FakeFactory {
            dropped: Arc::clone(&dropped),
        });
        let (tx, rx) = oneshot::channel::<()>();
        let sock_srv = sock.clone();
        let srv = tokio::spawn(async move {
            let _ = serve_unix(&sock_srv, factory, async {
                let _ = rx.await;
            })
            .await;
        });

        // Wait briefly for bind.
        for _ in 0..50 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        // 1. Capabilities + offline session.
        let stream = UnixStream::connect(&sock).await.expect("connect");
        let (mut ws, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
            .await
            .expect("handshake");
        ws.send(Message::Text(
            serde_json::to_string(&ClientMessage::Capabilities)
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
        let Message::Text(cap_txt) = ws.next().await.unwrap().unwrap() else {
            panic!("expected capabilities text");
        };
        let cap: ServerMessage = serde_json::from_str(&cap_txt).unwrap();
        assert!(
            matches!(cap, ServerMessage::Capabilities { ref protocol, .. } if protocol == PROTOCOL)
        );

        ws.send(Message::Text(
            serde_json::to_string(&ClientMessage::SessionStart {
                mode: DiarizationMode::Offline,
                sample_rate_hz: 16_000,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let Message::Text(ready_txt) = ws.next().await.unwrap().unwrap() else {
            panic!("expected ready");
        };
        assert!(matches!(
            serde_json::from_str::<ServerMessage>(&ready_txt).unwrap(),
            ServerMessage::SessionReady {
                mode: DiarizationMode::Offline,
                ..
            }
        ));

        // 2 seconds of silence = 64000 bytes.
        ws.send(Message::Binary(vec![0u8; 64_000].into()))
            .await
            .unwrap();
        ws.send(Message::Text(
            serde_json::to_string(&ClientMessage::AudioCommit)
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
        let Message::Text(done_txt) = ws.next().await.unwrap().unwrap() else {
            panic!("expected done");
        };
        let ServerMessage::Done { turns } = serde_json::from_str(&done_txt).unwrap() else {
            panic!("expected Done");
        };
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].speaker, 0);
        assert_eq!(turns[1].speaker, 1);
        drop(ws);

        // 2. Live session merges split window turns.
        let stream2 = UnixStream::connect(&sock).await.expect("connect 2");
        let (mut ws2, _) = tokio_tungstenite::client_async("ws://localhost/", stream2)
            .await
            .expect("handshake 2");
        ws2.send(Message::Text(
            serde_json::to_string(&ClientMessage::SessionStart {
                mode: DiarizationMode::Live,
                sample_rate_hz: 16_000,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let _ = ws2.next().await.unwrap().unwrap();
        ws2.send(Message::Binary(vec![0u8; 2560].into()))
            .await
            .unwrap();
        let Message::Text(turns_txt) = ws2.next().await.unwrap().unwrap() else {
            panic!("expected turns");
        };
        let ServerMessage::Turns { turns } = serde_json::from_str(&turns_txt).unwrap() else {
            panic!("expected Turns");
        };
        assert_eq!(turns.len(), 1);
        assert!((turns[0].end - 2.08).abs() < 1e-6);
        drop(ws2);

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(dropped.load(Ordering::SeqCst), 2);

        let _ = tx.send(());
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_env_is_neutral_outside_a_snap() {
        assert_eq!(
            render_provider_env("d", None, "diarization.sock"),
            format!(
                "PROVIDER_ID=d\nROLE=diarization\nUNIX_SOCKET=diarization.sock\nPROTOCOL={PROTOCOL}\n"
            )
        );
    }

    #[test]
    fn provider_env_in_a_snap_adds_the_identity_released_daemons_read() {
        let text = render_provider_env(
            "myna-diarization",
            Some(("myna-diarization", "i")),
            "d.sock",
        );
        assert!(text.starts_with("PROVIDER_ID=myna-diarization\nROLE=diarization\n"));
        assert!(text.ends_with("SNAP_NAME=myna-diarization\nSNAP_INSTANCE_NAME=i\n"));
    }
}
