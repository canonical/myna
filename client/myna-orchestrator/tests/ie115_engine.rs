//! A session that wants an engine names the server's pair for it in
//! `transcription.model`; one that wants none sends no model at all.

#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use futures_util::{SinkExt, StreamExt};
use myna_core::SessionConfig;
use myna_orchestrator::{BackendClient, WsUnixIe115Backend};
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio_tungstenite::tungstenite::Message;

struct Socket(std::path::PathBuf);

impl Drop for Socket {
    fn drop(&mut self) {
        drop(std::fs::remove_file(&self.0));
    }
}

/// A server listing `models`, answering every `capabilities.query`, and
/// returning the `session.update` of the one session it is given.
async fn model_sent(models: &[&str], engine: Option<&str>) -> Option<Value> {
    let path = std::env::temp_dir().join(format!(
        "myna-engine-{}-{}.sock",
        std::process::id(),
        engine.unwrap_or("none")
    ));
    drop(std::fs::remove_file(&path));
    let socket = Socket(path.clone());
    let listener = UnixListener::bind(&path).unwrap();
    let models: Vec<String> = models.iter().map(|m| (*m).to_owned()).collect();
    let (sent, update) = tokio::sync::oneshot::channel::<Value>();
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Some(sent)));
    let server = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (models, sent) = (models.clone(), std::sync::Arc::clone(&sent));
            // A connection each: the session's waits for its first frame
            // while the capabilities query is answered on another.
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let greeting = json!({"type": "session.created", "session": {}});
                ws.send(Message::text(greeting.to_string())).await.unwrap();
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    let frame: Value = serde_json::from_str(&text).unwrap();
                    if frame["type"] == "capabilities.query" {
                        let reply = json!({"type": "capabilities", "data": {"models": models}});
                        ws.send(Message::text(reply.to_string())).await.unwrap();
                    } else {
                        // Keep the guard alive through send, as in Edition 2021.
                        let mut pending = sent.lock().unwrap();
                        if let Some(sent) = pending.take() {
                            drop(sent.send(frame));
                        }
                    }
                }
            });
        }
    });
    let config = SessionConfig {
        engine: engine.map(str::to_owned),
        ..SessionConfig::default()
    };
    let _handle = WsUnixIe115Backend::new(&socket.0)
        .open_session(config)
        .await
        .expect("the session opens");
    let update = update.await.unwrap();
    server.abort();
    assert_eq!(update["type"], "session.update");
    update["session"]["audio"]["input"]["transcription"]
        .get("model")
        .cloned()
}

#[tokio::test]
async fn a_session_with_no_engine_sends_no_model() {
    let pairs = ["whisper-model-base@gpu", "whisper-model-base@cpu"];
    assert_eq!(model_sent(&pairs, None).await, None);
}

#[tokio::test]
async fn an_engine_is_asked_for_by_the_pair_the_server_lists() {
    let pairs = ["whisper-model-base@gpu", "whisper-model-base@cpu"];
    assert_eq!(
        model_sent(&pairs, Some("cpu")).await,
        Some(json!("whisper-model-base@cpu"))
    );
}

#[tokio::test]
async fn an_engine_the_server_does_not_list_leaves_the_choice_to_it() {
    assert_eq!(model_sent(&["whisper-model-base"], Some("gpu")).await, None);
}
