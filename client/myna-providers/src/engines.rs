//! What each connected speech model offers to run on and what it says it
//! does, asked of the model itself (`capabilities.query` loads nothing) and
//! published for Settings. Only a model with a choice of engines is listed
//! among the engines; every one is listed among the features.

use myna_graphs::engines::ModelEngines;
use myna_graphs::features::{Features, SpeechFeatures};
use myna_orchestrator::backend::share::BackendSocket;
use myna_orchestrator::query_capabilities;

/// One pass over the connected models.
#[derive(Debug, Default)]
pub struct Scan {
    /// Those that offer more than one engine.
    pub engines: Vec<ModelEngines>,
    pub features: Features,
}

/// Ask every connected speech model, and look for a speaker identification
/// provider. A model that does not answer offers no engine and is listed as
/// silent; one whose snap is unknown is left out.
pub async fn scan(backend: &BackendSocket) -> Scan {
    let mut found = Scan::default();
    for provider in backend.providers() {
        let Some(snap) = provider.id else {
            continue;
        };
        match query_capabilities(&provider.socket).await {
            Ok(caps) => {
                found
                    .engines
                    .extend(ModelEngines::from_capabilities(&snap, &caps));
                found
                    .features
                    .speech
                    .push(SpeechFeatures::from_capabilities(&snap, &caps));
            }
            Err(e) => {
                myna_core::info_log!("engines", "{snap}: {e}");
                found.features.speech.push(SpeechFeatures::silent(&snap));
            }
        }
    }
    found.features.default_speech = backend.resolve().ok().and_then(|provider| provider.id);
    if let BackendSocket::Search(dir) = backend {
        found.features.diarization = crate::diarization::discover_socket(Some(dir)).is_some();
    }
    found.engines.sort_by(|a, b| a.provider.cmp(&b.provider));
    found
        .features
        .speech
        .sort_by(|a, b| a.provider.cmp(&b.provider));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::net::UnixListener;
    use tokio_tungstenite::tungstenite::Message;

    /// A share with `provider.env` naming `snap`, whose socket lists `models`.
    fn share(snap: &str) -> (std::path::PathBuf, UnixListener) {
        let dir = std::env::temp_dir().join(format!("myna-engines-{}-{snap}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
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
        answer_with(listener, models, json!({})).await;
    }

    /// Answers `capabilities.query` with `models` plus the keys in `extra`.
    async fn answer_with(listener: UnixListener, models: Vec<&'static str>, extra: Value) {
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
                    let mut data = json!({
                        "models": models,
                        "memory": {"b@gpu": {"ram": 5, "vram": 7, "loaded": false}},
                        "memory_free": {"ram": 100}});
                    for (key, value) in extra.as_object().unwrap() {
                        data[key] = value.clone();
                    }
                    let reply = json!({"type": "capabilities", "data": data});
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

        let found = scan(&BackendSocket::Search(dir.clone().into()))
            .await
            .engines;

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].provider, "myna-whisper");
        assert_eq!(found[0].engines(), ["gpu", "cpu"]);
        assert_eq!(found[0].cost("gpu").unwrap().vram, 7);
        assert_eq!(found[0].free["ram"], 100);
        drop(std::fs::remove_dir_all(dir));
    }

    #[tokio::test]
    async fn a_model_with_one_engine_is_not_listed() {
        let models = vec!["b"];
        let (dir, listener) = share("myna-funasr");
        tokio::spawn(answer(listener, models));

        assert_eq!(
            scan(&BackendSocket::Search(dir.clone().into()))
                .await
                .engines,
            <[ModelEngines; 0]>::default()
        );
        drop(std::fs::remove_dir_all(dir));
    }

    #[tokio::test]
    async fn a_socket_with_no_known_snap_is_left_out() {
        let dir = std::env::temp_dir().join(format!("myna-engines-none-{}", std::process::id()));
        let found = scan(&BackendSocket::Fixed(dir)).await;
        assert_eq!(found.engines, <[ModelEngines; 0]>::default());
        assert_eq!(found.features.speech, <[SpeechFeatures; 0]>::default());
    }

    /// Every connected model is listed with what it says it does, one engine
    /// or several, so Diagnostics can name one that lacks word timings.
    #[tokio::test]
    async fn every_model_says_what_it_does() {
        let (dir, listener) = share("myna-parakeet");
        tokio::spawn(answer_with(
            listener,
            vec!["parakeet"],
            json!({"keywords": true, "timestamps": false, "version": "0.3.2", "streaming": true,
                   "runtime": {"device": "npu"}}),
        ));

        let found = scan(&BackendSocket::Search(dir.clone().into())).await;

        assert_eq!(
            found.features.speech,
            [SpeechFeatures {
                provider: "myna-parakeet".into(),
                answered: true,
                version: Some("0.3.2".into()),
                timestamps: Some(false),
                keywords: true,
                streaming: Some(true),
                device: Some("npu".into()),
                npu_refused: None,
            }]
        );
        assert!(!found.features.diarization);
        drop(std::fs::remove_dir_all(dir));
    }

    #[tokio::test]
    async fn a_model_that_does_not_answer_is_listed_as_silent() {
        let (dir, listener) = share("myna-nemotron");
        drop(listener);

        let found = scan(&BackendSocket::Search(dir.clone().into())).await;

        assert_eq!(
            found.features.speech,
            [SpeechFeatures::silent("myna-nemotron")]
        );
        drop(std::fs::remove_dir_all(dir));
    }

    #[tokio::test]
    async fn a_connected_speaker_identification_provider_is_seen() {
        let (dir, listener) = share("myna-indicconformer");
        tokio::spawn(answer(listener, vec!["f"]));
        let provider = dir.join("diarization");
        std::fs::create_dir_all(&provider).unwrap();
        std::fs::write(
            provider.join("provider.env"),
            "PROVIDER_ID=d\nROLE=diarization\nUNIX_SOCKET=d.sock\n",
        )
        .unwrap();
        let _diarizer = std::os::unix::net::UnixListener::bind(provider.join("d.sock")).unwrap();

        let found = scan(&BackendSocket::Search(dir.clone().into())).await;

        assert!(found.features.diarization);
        drop(std::fs::remove_dir_all(dir));
    }
}
