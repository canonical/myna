//! The provider's model-management RPC, over the socket the inference snap
//! shares.
//!
//! The contract is the provider's `models.*` request/reply protocol (myna
//! #124, `docs/model-install-rpc.md`): one JSON object per text frame on the
//! same WebSocket-over-Unix-socket the session protocol uses. The server
//! greets first; the client's first request selects the dialect and the
//! connection then serves further requests. Every reply names its type, and
//! a `provider.error` reply carries the stable `code` the UI branches on.
//!
//! Nothing here is privileged: installing and removing a model is the
//! provider's own work behind polkit, and this client only asks. One
//! connection per request keeps a provider restart from stranding a held
//! socket; the poll is once a second, so the handshake costs nothing.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::UnixStream;
use tokio::runtime::Runtime;
use tokio_tungstenite::tungstenite::Message;

use crate::adapters::provider_share;
use crate::command::CancellationToken;
use crate::ports::{
    ModelProvider, ModelProviderError, ModelState, ProviderModel, ProviderRef, ProviderStatus,
};

/// Every request and reply name, and every field this client reads, in one
/// place: the RPC is a contract with another process, and a name spelled
/// twice is a name that can drift. Additive fields and reply types are
/// ignored by design, so an unknown name never fails a reply.
pub mod wire {
    pub const RPC_VERSION: &str = "1";

    pub const FIELD_TYPE: &str = "type";
    pub const FIELD_VERSION: &str = "rpc_version";
    pub const FIELD_ID: &str = "id";
    pub const FIELD_DATA: &str = "data";
    pub const FIELD_MODELS: &str = "models";
    pub const FIELD_NAME: &str = "name";
    pub const FIELD_INSTALLED: &str = "installed";
    pub const FIELD_STATE: &str = "state";
    pub const FIELD_SIZE: &str = "size";
    pub const FIELD_ACTIVE: &str = "active";
    pub const FIELD_ERROR: &str = "error";
    pub const FIELD_ERROR_CODE: &str = "error_code";
    pub const FIELD_CODE: &str = "code";
    pub const FIELD_MESSAGE: &str = "message";

    pub const REQUEST_LIST: &str = "models.list";
    pub const REQUEST_STATUS: &str = "models.status";
    pub const REQUEST_INSTALL: &str = "models.install";
    pub const REQUEST_REMOVE: &str = "models.remove";

    pub const REPLY_MODELS: &str = "models";
    pub const REPLY_STATUS: &str = "models.status";
    pub const REPLY_ACCEPTED: &str = "model.accepted";
    pub const REPLY_ERROR: &str = "provider.error";

    pub const STATE_ABSENT: &str = "absent";
    pub const STATE_DOWNLOADING: &str = "downloading";
    pub const STATE_INSTALLING: &str = "installing";
    pub const STATE_REMOVING: &str = "removing";
    pub const STATE_READY: &str = "ready";
    pub const STATE_ERROR: &str = "error";

    /// The provider's polkit prompt was dismissed, or it timed out.
    pub const ERROR_CANCELLED: &str = "cancelled";
}

/// The connection URL is a formality over a Unix socket (there is no host);
/// the provider ignores the path and only needs a valid WS upgrade.
const WS_URL: &str = "ws://localhost/";

/// How long a provider has to accept the connection and the upgrade. A local
/// socket answers at once; anything near this is not running.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the greeting or a reply may take. `models.list` stats a
/// component directory and answers from memory.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);

/// The model provider over the connected shares: `scan` reads the plug's
/// directories, everything else speaks the RPC on the share's socket.
pub struct ProviderRpc {
    backend_dir: Option<PathBuf>,
}

impl ProviderRpc {
    /// The shares under `$SNAP_DATA/backend`; no provider at all in a tree
    /// build, which is a perfectly good answer for the model card.
    pub fn from_environment() -> Self {
        Self {
            backend_dir: provider_share::backend_dir(),
        }
    }

    /// The shares under `dir`, for tests and a rig with a known mount.
    pub fn new(backend_dir: PathBuf) -> Self {
        Self {
            backend_dir: Some(backend_dir),
        }
    }
}

impl Default for ProviderRpc {
    fn default() -> Self {
        Self::from_environment()
    }
}

#[async_trait(?Send)]
impl ModelProvider for ProviderRpc {
    fn scan(&self) -> Vec<ProviderRef> {
        self.backend_dir
            .as_deref()
            .map_or_else(Vec::new, provider_share::scan)
    }

    /// `models.list`, not `models.status`: both re-read the component state
    /// on every call, and the catalog reply also carries the model's name
    /// and installed size, which the ready card shows. One round trip.
    async fn status(
        &self,
        provider: &ProviderRef,
        cancellation: CancellationToken,
    ) -> Result<ProviderStatus, ModelProviderError> {
        let Some(socket) = provider.socket.clone() else {
            return Err(ModelProviderError::Unreachable);
        };
        let reply = request(
            socket,
            request_frame(wire::REQUEST_LIST, None),
            cancellation,
        )
        .await?;
        let reply_type = reply.get(wire::FIELD_TYPE).and_then(Value::as_str);
        if !matches!(reply_type, Some(wire::REPLY_MODELS | wire::REPLY_STATUS)) {
            return Err(ModelProviderError::Protocol);
        }
        Ok(status_from(parse_models(&reply)?))
    }

    async fn install(
        &self,
        provider: &ProviderRef,
        model: &str,
        cancellation: CancellationToken,
    ) -> Result<(), ModelProviderError> {
        self.decide(provider, wire::REQUEST_INSTALL, model, cancellation)
            .await
    }

    async fn remove(
        &self,
        provider: &ProviderRef,
        model: &str,
        cancellation: CancellationToken,
    ) -> Result<(), ModelProviderError> {
        self.decide(provider, wire::REQUEST_REMOVE, model, cancellation)
            .await
    }
}

impl ProviderRpc {
    async fn decide(
        &self,
        provider: &ProviderRef,
        request_type: &str,
        model: &str,
        cancellation: CancellationToken,
    ) -> Result<(), ModelProviderError> {
        let Some(socket) = provider.socket.clone() else {
            return Err(ModelProviderError::Unreachable);
        };
        let reply = request(
            socket,
            request_frame(request_type, Some(model)),
            cancellation,
        )
        .await?;
        match reply.get(wire::FIELD_TYPE).and_then(Value::as_str) {
            // Accepted means started, not finished: the card polls status.
            Some(wire::REPLY_ACCEPTED) => Ok(()),
            _ => Err(ModelProviderError::Protocol),
        }
    }
}

/// One request frame, its names taken from [`wire`] so the contract is
/// spelled once.
fn request_frame(request_type: &str, model: Option<&str>) -> Value {
    let mut frame = serde_json::Map::new();
    frame.insert(
        wire::FIELD_TYPE.to_owned(),
        Value::String(request_type.to_owned()),
    );
    frame.insert(
        wire::FIELD_VERSION.to_owned(),
        Value::String(wire::RPC_VERSION.to_owned()),
    );
    if let Some(model) = model {
        frame.insert(wire::FIELD_ID.to_owned(), Value::String(model.to_owned()));
    }
    Value::Object(frame)
}

/// One request, on the RPC's own one-worker runtime. The GLib main context
/// only awaits the handle; every socket operation and timeout runs on the
/// worker, so a wedged provider never blocks the window.
async fn request(
    socket: PathBuf,
    request: Value,
    cancellation: CancellationToken,
) -> Result<Value, ModelProviderError> {
    if cancellation.is_cancelled() {
        return Err(ModelProviderError::Cancelled);
    }
    let task = runtime().spawn(async move {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(ModelProviderError::Cancelled),
            reply = exchange(&socket, &request) => reply,
        }
    });
    task.await.map_err(|error| {
        myna_core::info_log!("settings", "provider RPC task failed: {error}");
        ModelProviderError::Protocol
    })?
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    #[expect(
        clippy::expect_used,
        reason = "a one-worker runtime has no configuration to reject"
    )]
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .thread_name("myna-model-rpc")
            .build()
            .expect("a one-worker tokio runtime cannot fail to start")
    })
}

async fn exchange(socket: &Path, request: &Value) -> Result<Value, ModelProviderError> {
    let stream = timed(CONNECT_TIMEOUT, UnixStream::connect(socket))
        .await?
        .map_err(|error| {
            myna_core::info_log!("settings", "provider {}: {error}", socket.display());
            ModelProviderError::Unreachable
        })?;
    let (mut ws, _response) = timed(
        CONNECT_TIMEOUT,
        tokio_tungstenite::client_async(WS_URL, stream),
    )
    .await?
    .map_err(|error| {
        myna_core::info_log!("settings", "provider handshake failed: {error}");
        ModelProviderError::Protocol
    })?;

    // The server speaks first with the session greeting; skip it, and any
    // ping/pong ahead of it.
    drop(timed(RESPONSE_TIMEOUT, read_text(&mut ws)).await??);

    let text = serde_json::to_string(request).map_err(|error| {
        myna_core::info_log!("settings", "cannot serialize the request: {error}");
        ModelProviderError::Protocol
    })?;
    timed(RESPONSE_TIMEOUT, ws.send(Message::text(text)))
        .await?
        .map_err(|error| {
            myna_core::info_log!("settings", "provider write failed: {error}");
            ModelProviderError::Unreachable
        })?;

    loop {
        let text = timed(RESPONSE_TIMEOUT, read_text(&mut ws)).await??;
        let reply: Value = serde_json::from_str(&text).map_err(|error| {
            myna_core::info_log!("settings", "provider sent invalid JSON: {error}");
            ModelProviderError::Protocol
        })?;
        let Some(reply_type) = reply.get(wire::FIELD_TYPE).and_then(Value::as_str) else {
            // An additive frame this client predates; the reply still comes.
            continue;
        };
        match reply_type {
            wire::REPLY_ERROR => return Err(refusal(&reply)),
            wire::REPLY_MODELS | wire::REPLY_STATUS | wire::REPLY_ACCEPTED => return Ok(reply),
            other => {
                myna_core::info_log!("settings", "provider sent unknown reply type {other:?}");
                continue;
            }
        }
    }
}

/// `fut` with `timeout`, reading the elapsed case as [`ModelProviderError::Timeout`].
async fn timed<T>(
    timeout: Duration,
    future: impl std::future::Future<Output = T>,
) -> Result<T, ModelProviderError> {
    tokio::time::timeout(timeout, future)
        .await
        .map_err(|_elapsed| ModelProviderError::Timeout)
}

/// The next text frame, whatever binary or control frames precede it.
async fn read_text(
    ws: &mut tokio_tungstenite::WebSocketStream<UnixStream>,
) -> Result<String, ModelProviderError> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                return Err(ModelProviderError::Unreachable)
            }
            Some(Ok(_)) => continue,
        }
    }
}

/// A `provider.error` reply as a typed refusal. The provider's message is
/// for the log; the card speaks its own words.
fn refusal(reply: &Value) -> ModelProviderError {
    let code = reply.get(wire::FIELD_CODE).and_then(Value::as_str);
    let message = reply
        .get(wire::FIELD_MESSAGE)
        .and_then(Value::as_str)
        .unwrap_or_default();
    myna_core::info_log!(
        "settings",
        "provider refused the request: {}: {message}",
        code.unwrap_or("no code")
    );
    match code {
        Some(wire::ERROR_CANCELLED) => ModelProviderError::Cancelled,
        _ => ModelProviderError::Refused,
    }
}

/// One model as the wire reports it, `active` included: the card shows the
/// model the provider serves, not whichever came first.
struct WireModel {
    id: String,
    name: String,
    state: ModelState,
    bytes: Option<u64>,
    message: Option<String>,
    active: bool,
}

fn parse_models(reply: &Value) -> Result<Vec<WireModel>, ModelProviderError> {
    // `data.models`, the contract's shape; a top-level `models` is accepted
    // for the earlier draft of the vocabulary.
    let models = reply
        .get(wire::FIELD_DATA)
        .and_then(|data| data.get(wire::FIELD_MODELS))
        .or_else(|| reply.get(wire::FIELD_MODELS))
        .and_then(Value::as_array)
        .ok_or(ModelProviderError::Protocol)?;
    Ok(models.iter().filter_map(parse_model).collect())
}

/// A model entry; an entry without an id cannot be installed or removed, so
/// it is dropped rather than shown. Every other field is optional.
fn parse_model(value: &Value) -> Option<WireModel> {
    let id = value
        .get(wire::FIELD_ID)
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?
        .to_owned();
    let name = value
        .get(wire::FIELD_NAME)
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(&id)
        .to_owned();
    let state = value
        .get(wire::FIELD_STATE)
        .and_then(Value::as_str)
        .map_or(ModelState::Unknown, state_of);
    let bytes = value
        .get(wire::FIELD_SIZE)
        .and_then(Value::as_str)
        .and_then(parse_size);
    let message = value
        .get(wire::FIELD_ERROR)
        .and_then(Value::as_str)
        .map(str::to_owned);
    let active = value
        .get(wire::FIELD_ACTIVE)
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(WireModel {
        id,
        name,
        state,
        bytes,
        message,
        active,
    })
}

fn state_of(state: &str) -> ModelState {
    match state {
        wire::STATE_ABSENT => ModelState::Absent,
        // Work in flight, whatever the provider calls it; v1 has no
        // percentage to show, so the card shows one indeterminate state.
        wire::STATE_DOWNLOADING | wire::STATE_INSTALLING | wire::STATE_REMOVING => {
            ModelState::Downloading
        }
        wire::STATE_READY => ModelState::Ready,
        wire::STATE_ERROR => ModelState::Error,
        _ => ModelState::Unknown,
    }
}

fn status_from(models: Vec<WireModel>) -> ProviderStatus {
    let active = models
        .iter()
        .position(|model| model.active)
        .unwrap_or_default();
    let served = models.get(active);
    ProviderStatus {
        state: served.map_or(ModelState::Unknown, |model| model.state),
        model: served.map(|model| model.id.clone()),
        // The model RPC names no engine; the provider's `status` command
        // does, and the card does not show one.
        engine: None,
        message: served.and_then(|model| model.message.clone()),
        models: models
            .into_iter()
            .map(|model| ProviderModel {
                id: model.id,
                name: model.name,
                state: model.state,
                bytes: model.bytes,
                message: model.message,
            })
            .collect(),
    }
}

/// A human-formatted size as the provider reports it (`812 MB`, `~700 MB`,
/// `1.2 GB`, `812 MiB`), in bytes. SI and IEC suffixes both parse; anything
/// else is no size at all, and the card shows the name alone.
fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim().trim_start_matches('~').trim();
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let factor = match unit.trim().to_ascii_uppercase().as_str() {
        "B" => 1.0,
        "KB" => 1_000.0,
        "MB" => 1_000_000.0,
        "GB" => 1_000_000_000.0,
        "TB" => 1_000_000_000_000.0,
        "KIB" => 1024.0,
        "MIB" => 1024.0 * 1024.0,
        "GIB" => 1024.0 * 1024.0 * 1024.0,
        "TIB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = number * factor;
    (bytes.is_finite() && bytes >= 0.0).then(|| bytes.round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn reply(json: Value) -> Vec<WireModel> {
        parse_models(&json).expect("models")
    }

    fn model(id: &str, state: &str, active: bool) -> Value {
        json!({
            "id": id,
            "name": format!("{id} name"),
            "state": state,
            "active": active,
        })
    }

    /// The served model decides the card's state; the others stay in the
    /// list for a provider that offers several.
    #[test]
    fn the_active_model_is_the_one_the_card_reports() {
        let status = status_from(reply(json!({
            "data": { "models": [
                model("model-int8", "absent", false),
                model("model-fp32", "ready", true),
            ]},
        })));
        assert_eq!(status.state, ModelState::Ready);
        assert_eq!(status.model.as_deref(), Some("model-fp32"));
        assert_eq!(status.models.len(), 2);
        assert_eq!(status.models[0].state, ModelState::Absent);
    }

    /// Without an active flag the first model is the one served: a provider
    /// with one model does not have to mark it.
    #[test]
    fn the_first_model_stands_in_when_none_is_marked_active() {
        let status = status_from(reply(json!({
            "data": { "models": [
                model("only", "absent", false),
            ]},
        })));
        assert_eq!(status.model.as_deref(), Some("only"));
        assert_eq!(status.state, ModelState::Absent);
    }

    #[test]
    fn an_empty_catalog_is_unknown_not_an_error() {
        let status = status_from(reply(json!({
            "data": { "models": [] },
        })));
        assert_eq!(status.state, ModelState::Unknown);
        assert_eq!(status.model, None);
        assert_eq!(status.models, Vec::new());
    }

    /// Every in-flight state reads as one indeterminate download, and an
    /// unknown state is unknown, never ready.
    #[test]
    fn states_map_to_the_five_the_card_shows() {
        let cases = [
            ("absent", ModelState::Absent),
            ("downloading", ModelState::Downloading),
            ("installing", ModelState::Downloading),
            ("removing", ModelState::Downloading),
            ("ready", ModelState::Ready),
            ("error", ModelState::Error),
            ("quantum", ModelState::Unknown),
        ];
        for (wire_state, expected) in cases {
            assert_eq!(state_of(wire_state), expected, "{wire_state}");
        }
    }

    /// Unknown fields and types are additive, not errors: a newer provider
    /// must never break an older Settings.
    #[test]
    fn unknown_fields_and_types_are_ignored() {
        let parsed = reply(json!({
            "future_top_level": 1,
            "data": {
                "models": [{
                    "id": "model-int8",
                    "name": "Parakeet",
                    "state": "ready",
                    "size": "812 MB",
                    "installed": true,
                    "active": true,
                    "error": null,
                    "error_code": null,
                    "future_field": {"nested": [1, 2, 3]},
                }],
            },
        }));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].state, ModelState::Ready);
        assert_eq!(parsed[0].bytes, Some(812_000_000));
    }

    /// An entry the client cannot name is dropped; the rest still shows.
    #[test]
    fn an_entry_without_an_id_is_dropped() {
        let parsed = reply(json!({
            "data": { "models": [
                { "state": "ready" },
                { "id": "", "state": "ready" },
                model("kept", "ready", true),
            ]},
        }));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "kept");
    }

    /// A reply with no catalog at all is a protocol error, not an empty one:
    /// the card must not offer to install into a provider it cannot read.
    #[test]
    fn a_reply_without_a_catalog_is_a_protocol_error() {
        for reply in [
            json!({ "type": wire::REPLY_MODELS }),
            json!({ "data": { "models": "nope" } }),
        ] {
            assert_eq!(
                parse_models(&reply).err(),
                Some(ModelProviderError::Protocol)
            );
        }
    }

    /// The earlier draft of the vocabulary put `models` at the top level;
    /// accepting both costs nothing and reconciles the two shapes.
    #[test]
    fn a_top_level_catalog_is_accepted_too() {
        let parsed = reply(json!({
            "models": [model("model-int8", "ready", true)],
        }));
        assert_eq!(parsed.len(), 1);
    }

    #[test]
    fn sizes_parse_from_the_providers_words() {
        assert_eq!(parse_size("812 MB"), Some(812_000_000));
        assert_eq!(parse_size("~700 MB"), Some(700_000_000));
        assert_eq!(parse_size("1.2 GB"), Some(1_200_000_000));
        assert_eq!(parse_size("812 MiB"), Some(851_443_712));
        assert_eq!(parse_size(" 729 mb "), Some(729_000_000));
        assert_eq!(parse_size("1 B"), Some(1));
        assert_eq!(parse_size("812"), None);
        assert_eq!(parse_size("MB"), None);
        assert_eq!(parse_size("a lot"), None);
        assert_eq!(parse_size(""), None);
    }

    #[test]
    fn a_provider_without_a_socket_is_unreachable() {
        let provider = ProviderRef {
            snap: "myna-parakeet".into(),
            share: PathBuf::from("/nonexistent"),
            socket: None,
        };
        let runtime = Runtime::new().expect("test runtime");
        let status = runtime.block_on(
            ProviderRpc::new(PathBuf::from("/nonexistent"))
                .status(&provider, CancellationToken::new()),
        );
        assert_eq!(status, Err(ModelProviderError::Unreachable));
    }

    /// A cancelled token wins before any connection is attempted, so closing
    /// the window cannot leave a request running.
    #[test]
    fn a_cancelled_request_never_connects() {
        let provider = ProviderRef {
            snap: "myna-parakeet".into(),
            share: PathBuf::from("/nonexistent"),
            socket: Some(PathBuf::from("/nonexistent/myna.sock")),
        };
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let runtime = Runtime::new().expect("test runtime");
        let status = runtime.block_on(
            ProviderRpc::new(PathBuf::from("/nonexistent")).status(&provider, cancellation),
        );
        assert_eq!(status, Err(ModelProviderError::Cancelled));
    }

    /// The provider's error code picks the typed refusal; the polkit
    /// dismissal is the one that reads as cancelled.
    #[test]
    fn refusals_keep_the_polkit_dismissal_apart() {
        let refused = json!({
            "type": wire::REPLY_ERROR,
            "code": "unauthorized",
            "message": "not authorized",
        });
        assert_eq!(refusal(&refused), ModelProviderError::Refused);
        let cancelled = json!({
            "type": wire::REPLY_ERROR,
            "code": wire::ERROR_CANCELLED,
        });
        assert_eq!(refusal(&cancelled), ModelProviderError::Cancelled);
        let busy = json!({ "type": wire::REPLY_ERROR, "code": "busy" });
        assert_eq!(refusal(&busy), ModelProviderError::Refused);
    }
}
