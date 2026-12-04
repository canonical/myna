//! What each connected speech model offers to run on, asked of the model
//! itself (`capabilities.query` loads nothing) and published for Settings.
//! Only a model with a choice of engines is listed.

use myna_core::engines::ModelEngines;
use myna_orchestrator::backend::share::BackendSocket;
use myna_orchestrator::query_capabilities;

/// The engines of every connected speech model that offers more than one. A
/// model that does not answer, or whose snap is unknown, offers nothing.
pub async fn scan(backend: &BackendSocket) -> Vec<ModelEngines> {
    let mut found = Vec::new();
    for provider in backend.providers() {
        let Some(snap) = provider.snap_name else {
            continue;
        };
        match query_capabilities(&provider.socket).await {
            Ok(caps) => found.extend(ModelEngines::from_capabilities(&snap, &caps)),
            Err(e) => myna_core::info_log!("engines", "{snap}: {e}"),
        }
    }
    found.sort_by(|a, b| a.snap.cmp(&b.snap));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use tokio::net::UnixListener;
    use tokio_tungstenite::tungstenite::Message;

    /// A share with `provider.env` naming `snap`, whose socket lists `models`.
    fn share(snap: &str) -> (std::path::PathBuf, UnixListener) {
        let dir = std::env::temp_dir().join(format!("myna-engines-{}-{snap}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let provider = dir.join("provider");
        std::fs::create_dir_all(&provider).unwrap();
        std::fs::write(
            provider.join("provider.env"),
            format!("SNAP_NAME={snap}\nSNAP_INSTANCE_NAME={snap}\nUNIX_SOCKET=myna.sock\n"),
        )
        .unwrap();
        let listener = UnixListener::bind(provider.join("myna.sock")).unwrap();
        (dir, listener)
    }

    async fn answer(listener: UnixListener, models: Vec<&'static str>) {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            ws.send(Message::text(
                json!({"type": "session.created"}).to_string(),
            ))
            .await
            .unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["type"] == "capabilities.query" {
                    let reply = json!({"type": "capabilities", "data": {
                        "models": models,
                        "memory": {"b@gpu": {"ram": 5, "vram": 7, "loaded": false}},
                        "memory_free": {"ram": 100}}});
                    ws.send(Message::text(reply.to_string())).await.unwrap();
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn a_model_with_two_engines_is_listed_with_its_costs() {
        let models = vec!["b@gpu", "b@cpu"];
        let (dir, listener) = share("myna-whisper");
        tokio::spawn(answer(listener, models));

        let found = scan(&BackendSocket::Search(dir.clone())).await;

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].snap, "myna-whisper");
        assert_eq!(found[0].engines(), ["gpu", "cpu"]);
        assert_eq!(found[0].cost("gpu").unwrap().vram, 7);
        assert_eq!(found[0].free["ram"], 100);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_model_with_one_engine_is_not_listed() {
        let models = vec!["b"];
        let (dir, listener) = share("myna-funasr");
        tokio::spawn(answer(listener, models));

        assert!(scan(&BackendSocket::Search(dir.clone())).await.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_socket_with_no_known_snap_is_left_out() {
        let dir = std::env::temp_dir().join(format!("myna-engines-none-{}", std::process::id()));
        assert!(scan(&BackendSocket::Fixed(dir)).await.is_empty());
    }
}
