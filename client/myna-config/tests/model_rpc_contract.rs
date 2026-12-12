//! The model-management RPC against recorded provider frames.
//!
//! The fixture files are transcripts of what a provider sends (myna #124,
//! `docs/model-install-rpc.md`): the greeting, then one reply per request,
//! additive frames and unknown fields included. A blocking fake provider
//! replays them over a real Unix socket, so the adapter is exercised end to
//! end - handshake, framing, timeout-free reply matching and typed refusals -
//! without snapd, polkit or a model.

#![expect(clippy::panic, reason = "integration test helpers")]
#![expect(
    clippy::indexing_slicing,
    reason = "fixture fields are asserted present by the test's own parsing"
)]
#![expect(clippy::expect_used, reason = "integration test helpers")]

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myna_config::adapters::provider_rpc::ProviderRpc;
use myna_config::command::CancellationToken;
use myna_config::ports::{ModelProvider, ModelProviderError, ModelState, ProviderRef};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

/// One request and the frames the provider sent back for it.
struct Exchange {
    request: Value,
    frames: Vec<String>,
}

/// A recorded transcript: the greeting and the exchanges, in order.
struct Recording {
    greeting: String,
    exchanges: Vec<Exchange>,
}

impl Recording {
    fn load(name: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/model_rpc")
            .join(name);
        let text = std::fs::read_to_string(&path).expect("fixture");
        let value: Value = serde_json::from_str(&text).expect("fixture JSON");
        let frames = |entry: &Value| {
            entry["frames"]
                .as_array()
                .expect("frames")
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        Self {
            greeting: value["greeting"].to_string(),
            exchanges: value["exchanges"]
                .as_array()
                .expect("exchanges")
                .iter()
                .map(|entry| Exchange {
                    request: entry["request"].clone(),
                    frames: frames(entry),
                })
                .collect(),
        }
    }

    /// The recorded reply for `request`, matched by type and id.
    fn reply(&self, request: &Value) -> Vec<String> {
        self.exchanges
            .iter()
            .find(|exchange| {
                exchange.request["type"] == request["type"]
                    && exchange.request["id"] == request["id"]
            })
            .map(|exchange| exchange.frames.clone())
            .unwrap_or_else(|| panic!("no recorded reply for {request}"))
    }
}

/// A share directory holding `provider.env` and a socket served by the
/// replaying provider.
struct FakeProvider {
    root: PathBuf,
    mismatches: Arc<Mutex<Vec<String>>>,
}

impl FakeProvider {
    fn new(tag: &str, recording: Recording) -> Self {
        let root = std::env::temp_dir().join(format!(
            "myna-model-rpc-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        drop(std::fs::remove_dir_all(&root));
        let share = root.join("provider");
        std::fs::create_dir_all(&share).expect("share");
        std::fs::write(
            share.join("provider.env"),
            "SNAP_NAME=myna-parakeet\nSNAP_INSTANCE_NAME=myna-parakeet\nUNIX_SOCKET=myna.sock\n",
        )
        .expect("provider.env");
        let mismatches = Arc::new(Mutex::new(Vec::new()));
        let listener = UnixListener::bind(share.join("myna.sock")).expect("bind");
        let recorded = recording.exchanges.len();
        let seen = mismatches.clone();
        std::thread::spawn(move || {
            for _ in 0..recorded {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                drop(stream.set_read_timeout(Some(Duration::from_secs(10))));
                let Ok(mut ws) = tokio_tungstenite::tungstenite::accept(stream) else {
                    continue;
                };
                drop(ws.send(Message::text(recording.greeting.clone())));
                let Ok(frame) = ws.read() else { continue };
                let Ok(text) = frame.to_text() else { continue };
                let request: Value = serde_json::from_str(text).expect("request JSON");
                let frames = recording.reply(&request);
                for frame in frames {
                    if ws.send(Message::text(frame)).is_err() {
                        break;
                    }
                }
                if let Some(expectation) = recording
                    .exchanges
                    .iter()
                    .find(|exchange| exchange.request["type"] == request["type"])
                {
                    if request["rpc_version"] != expectation.request["rpc_version"] {
                        seen.lock().expect("lock").push(format!(
                            "rpc_version: sent {} for {}",
                            request["rpc_version"], request["type"]
                        ));
                    }
                }
                drop(ws.close(None));
            }
        });
        Self { root, mismatches }
    }

    fn rpc(&self) -> ProviderRpc {
        ProviderRpc::new(self.root.clone())
    }

    fn provider(&self) -> ProviderRef {
        let found = self.rpc().scan();
        assert_eq!(found.len(), 1, "one recorded provider: {found:?}");
        found.into_iter().next().expect("one provider")
    }

    fn assert_requests_matched(&self) {
        let mismatches = self.mismatches.lock().expect("lock");
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Runtime::new()
        .expect("test runtime")
        .block_on(future)
}

/// The recorded catalog: the served model is ready, with the size the ready
/// card shows, and the other model stays listed.
#[test]
fn a_recorded_catalog_reads_as_the_served_models_state() {
    let fake = FakeProvider::new("list", Recording::load("recorded-provider-v1.json"));
    let provider = fake.provider();
    assert_eq!(provider.snap, "myna-parakeet");

    let status = block_on(fake.rpc().status(&provider, CancellationToken::new())).expect("status");

    assert_eq!(status.state, ModelState::Ready);
    assert_eq!(status.model.as_deref(), Some("model-parakeet-int8"));
    assert_eq!(status.models.len(), 2);
    assert_eq!(status.models[0].name, "Parakeet TDT 0.6B v3 (int8)");
    assert_eq!(status.models[0].bytes, Some(812_000_000));
    assert_eq!(status.models[1].state, ModelState::Absent);
    fake.assert_requests_matched();
}

/// An accepted install or removal is only a start; the adapter reports
/// success and leaves the polling to the card. An additive `models.progress`
/// frame ahead of the reply is skipped.
#[test]
fn recorded_acceptances_start_an_install_and_a_removal() {
    let fake = FakeProvider::new("decide", Recording::load("recorded-provider-v1.json"));
    let provider = fake.provider();

    block_on(
        fake.rpc()
            .install(&provider, "model-parakeet-int8", CancellationToken::new()),
    )
    .expect("install accepted");
    block_on(
        fake.rpc()
            .remove(&provider, "model-parakeet-int8", CancellationToken::new()),
    )
    .expect("removal accepted");
    fake.assert_requests_matched();
}

/// A dismissed polkit prompt is a refusal, not a protocol error, and the
/// provider keeps answering: the next poll still reads the state.
#[test]
fn a_recorded_refusal_is_typed_and_status_stays_pollable() {
    let fake = FakeProvider::new("refusal", Recording::load("refusal-provider-v1.json"));
    let provider = fake.provider();

    let refused = block_on(fake.rpc().install(
        &provider,
        "model-parakeet-int8",
        CancellationToken::new(),
    ));
    assert_eq!(refused, Err(ModelProviderError::Cancelled));

    let status = block_on(fake.rpc().status(&provider, CancellationToken::new())).expect("status");
    assert_eq!(status.state, ModelState::Absent);
    fake.assert_requests_matched();
}

/// The fake provider's socket is gone once its share is: a closed window or
/// a stopped backend reads as unreachable, never as a hang.
#[test]
fn a_stopped_provider_is_unreachable() {
    let root = std::env::temp_dir().join(format!("myna-model-rpc-gone-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    let share = root.join("provider");
    std::fs::create_dir_all(&share).expect("share");
    std::fs::write(
        share.join("provider.env"),
        "SNAP_NAME=myna-parakeet\nUNIX_SOCKET=myna.sock\n",
    )
    .expect("provider.env");

    let rpc = ProviderRpc::new(root.clone());
    let provider = rpc.scan().into_iter().next().expect("a connected share");
    let status = block_on(rpc.status(&provider, CancellationToken::new()));

    assert_eq!(status, Err(ModelProviderError::Unreachable));
    drop(std::fs::remove_dir_all(&root));
}
