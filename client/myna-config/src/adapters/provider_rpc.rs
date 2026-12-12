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

use std::future::Future;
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
    ModelDecision, ModelFailure, ModelProvider, ModelProviderError, ModelState, ProviderModel,
    ProviderRef, ProviderStatus, AUTHORIZATION_WINDOW,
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

    /// The asynchronous code a failed removal carries. Every other code in a
    /// `state: "error"` model is an install or a state Myna could not reach.
    pub const ERROR_REMOVE_FAILED: &str = "remove_failed";
}

/// The connection URL is a formality over a Unix socket (there is no host);
/// the provider ignores the path and only needs a valid WS upgrade.
const WS_URL: &str = "ws://localhost/";

/// How long a provider has to accept the connection and the upgrade. A local
/// socket answers at once; anything near this is not running.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the greeting or a list/status reply may take. `models.list`
/// stats a component directory and answers from memory.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long install and remove may take to reply. The provider asks polkit,
/// and a person may take their time at the prompt: the server allows 120 s,
/// so the client must wait longer than that rather than mistake a slow
/// authentication for a failure.
const AUTHORIZE_TIMEOUT: Duration = Duration::from_secs(AUTHORIZATION_WINDOW.as_secs() + 10);

/// The client's budgets, separated because the privileged requests wait on a
/// person and the polls must not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcTimeouts {
    pub connect: Duration,
    pub reply: Duration,
    pub authorize: Duration,
}

impl Default for RpcTimeouts {
    fn default() -> Self {
        Self {
            connect: CONNECT_TIMEOUT,
            reply: RESPONSE_TIMEOUT,
            authorize: AUTHORIZE_TIMEOUT,
        }
    }
}

/// The model provider over the connected shares: `scan` reads the plug's
/// directories, everything else speaks the RPC on the share's socket.
pub struct ProviderRpc {
    backend_dir: Option<PathBuf>,
    timeouts: RpcTimeouts,
}

impl ProviderRpc {
    /// The shares under `$SNAP_DATA/backend`; no provider at all in a tree
    /// build, which is a perfectly good answer for the model card.
    pub fn from_environment() -> Self {
        Self {
            backend_dir: provider_share::backend_dir(),
            timeouts: RpcTimeouts::default(),
        }
    }

    /// The shares under `dir`, for tests and a rig with a known mount.
    pub fn new(backend_dir: PathBuf) -> Self {
        Self {
            backend_dir: Some(backend_dir),
            timeouts: RpcTimeouts::default(),
        }
    }

    /// [`ProviderRpc::new`] with shorter budgets, for a rig or a test that
    /// cannot wait out a real authorization window.
    pub fn with_timeouts(backend_dir: PathBuf, timeouts: RpcTimeouts) -> Self {
        Self {
            backend_dir: Some(backend_dir),
            timeouts,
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
            self.timeouts.connect,
            self.timeouts.reply,
        )
        .await
        .map_err(|missed| missed.error)?;
        let reply_type = reply.get(wire::FIELD_TYPE).and_then(Value::as_str);
        if !matches!(reply_type, Some(wire::REPLY_MODELS | wire::REPLY_STATUS)) {
            return Err(ModelProviderError::Protocol);
        }
        status_from(parse_models(&reply)?)
    }

    async fn install(
        &self,
        provider: &ProviderRef,
        model: &str,
        cancellation: CancellationToken,
    ) -> Result<ModelDecision, ModelProviderError> {
        self.decide(provider, wire::REQUEST_INSTALL, model, cancellation)
            .await
    }

    async fn remove(
        &self,
        provider: &ProviderRef,
        model: &str,
        cancellation: CancellationToken,
    ) -> Result<ModelDecision, ModelProviderError> {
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
    ) -> Result<ModelDecision, ModelProviderError> {
        let Some(socket) = provider.socket.clone() else {
            return Err(ModelProviderError::Unreachable);
        };
        let reply = match request(
            socket,
            request_frame(request_type, Some(model)),
            cancellation,
            self.timeouts.connect,
            self.timeouts.authorize,
        )
        .await
        {
            Ok(reply) => reply,
            // A definite answer: the provider refused it.
            Err(Missed {
                error: ModelProviderError::Refused,
                ..
            }) => return Err(ModelProviderError::Refused),
            Err(Missed {
                error: ModelProviderError::Cancelled,
                ..
            }) => return Err(ModelProviderError::Cancelled),
            // The frame went out and no answer came back: timeout, a lost
            // connection, or a reply this client could not read. The
            // provider may still finish its polkit check and start the
            // work. Poll status rather than resend: a second install could
            // start a second authorization.
            Err(Missed { sent: true, .. }) => return Ok(ModelDecision::Unconfirmed),
            Err(Missed { error, .. }) => return Err(error),
        };
        match reply.get(wire::FIELD_TYPE).and_then(Value::as_str) {
            // Accepted means started, not finished: the card polls status.
            Some(wire::REPLY_ACCEPTED) => Ok(ModelDecision::Accepted),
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

/// A request failure, and whether the request frame had already gone out
/// when it happened. Only a missed reply to a sent frame can leave work
/// pending at the provider.
struct Missed {
    error: ModelProviderError,
    sent: bool,
}

impl Missed {
    fn before(error: ModelProviderError) -> Self {
        Self { error, sent: false }
    }

    fn after(error: ModelProviderError) -> Self {
        Self { error, sent: true }
    }
}

/// One request, on the RPC's own one-worker runtime. The GLib main context
/// only awaits the handle; every socket operation and timeout runs on the
/// worker, so a wedged provider never blocks the window.
async fn request(
    socket: PathBuf,
    request: Value,
    cancellation: CancellationToken,
    connect_timeout: Duration,
    reply_timeout: Duration,
) -> Result<Value, Missed> {
    if cancellation.is_cancelled() {
        return Err(Missed::before(ModelProviderError::Cancelled));
    }
    let task = runtime().spawn(async move {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(Missed::before(ModelProviderError::Cancelled)),
            reply = exchange(&socket, &request, connect_timeout, reply_timeout) => reply,
        }
    });
    task.await.map_err(|error| {
        myna_core::info_log!("settings", "provider RPC task failed: {error}");
        Missed::after(ModelProviderError::Protocol)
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

async fn exchange(
    socket: &Path,
    request: &Value,
    connect_timeout: Duration,
    reply_timeout: Duration,
) -> Result<Value, Missed> {
    let stream = timed(connect_timeout, UnixStream::connect(socket))
        .await
        .map_err(Missed::before)?
        .map_err(|error| {
            myna_core::info_log!("settings", "provider {}: {error}", socket.display());
            Missed::before(ModelProviderError::Unreachable)
        })?;
    let (mut ws, _response) = timed(
        connect_timeout,
        tokio_tungstenite::client_async(WS_URL, stream),
    )
    .await
    .map_err(Missed::before)?
    .map_err(|error| {
        myna_core::info_log!("settings", "provider handshake failed: {error}");
        Missed::before(ModelProviderError::Protocol)
    })?;

    // The server speaks first with the session greeting; skip it, and any
    // ping/pong ahead of it.
    let greeting = timed(RESPONSE_TIMEOUT, read_text(&mut ws))
        .await
        .map_err(Missed::before)?
        .map_err(Missed::before)?;
    drop(greeting);

    let text = serde_json::to_string(request).map_err(|error| {
        myna_core::info_log!("settings", "cannot serialize the request: {error}");
        Missed::before(ModelProviderError::Protocol)
    })?;
    // From here the frame may reach the provider, so every failure is
    // "after": a privileged request is never resent on a guess.
    timed(reply_timeout, ws.send(Message::text(text)))
        .await
        .map_err(Missed::after)?
        .map_err(|error| {
            myna_core::info_log!("settings", "provider write failed: {error}");
            Missed::after(ModelProviderError::Unreachable)
        })?;

    loop {
        let text = timed(reply_timeout, read_text(&mut ws))
            .await
            .map_err(Missed::after)?
            .map_err(Missed::after)?;
        let reply: Value = serde_json::from_str(&text).map_err(|error| {
            myna_core::info_log!("settings", "provider sent invalid JSON: {error}");
            Missed::after(ModelProviderError::Protocol)
        })?;
        let Some(reply_type) = reply.get(wire::FIELD_TYPE).and_then(Value::as_str) else {
            // An additive frame this client predates; the reply still comes.
            continue;
        };
        match reply_type {
            wire::REPLY_ERROR => {
                check_rpc_version(&reply)?;
                return Err(Missed::after(refusal(&reply)));
            }
            wire::REPLY_MODELS | wire::REPLY_STATUS | wire::REPLY_ACCEPTED => {
                check_rpc_version(&reply)?;
                return Ok(reply);
            }
            other => {
                myna_core::info_log!("settings", "provider sent unknown reply type {other:?}");
                continue;
            }
        }
    }
}

/// A reply must speak the version this client implements. A provider that
/// names another version is not guessed at; the card says it cannot read the
/// answer. A reply with no version is accepted for the earlier draft.
fn check_rpc_version(reply: &Value) -> Result<(), Missed> {
    match reply.get(wire::FIELD_VERSION).and_then(Value::as_str) {
        Some(version) if version == wire::RPC_VERSION => Ok(()),
        Some(version) => {
            myna_core::info_log!(
                "settings",
                "provider answered rpc_version {version:?}, not {}",
                wire::RPC_VERSION
            );
            Err(Missed::after(ModelProviderError::Protocol))
        }
        None => Ok(()),
    }
}

/// `fut` with `timeout`, reading the elapsed case as [`ModelProviderError::Timeout`].
async fn timed<T>(
    timeout: Duration,
    future: impl Future<Output = T>,
) -> Result<T, ModelProviderError> {
    tokio::time::timeout(timeout, future)
        .await
        .map_err(|elapsed| {
            myna_core::info_log!("settings", "provider request timed out: {elapsed}");
            ModelProviderError::Timeout
        })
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
    failure: Option<ModelFailure>,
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
    let mut parsed = Vec::with_capacity(models.len());
    for entry in models {
        let active = entry
            .get(wire::FIELD_ACTIVE)
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match parse_model(entry) {
            Some(model) => parsed.push(model),
            // The model the provider says it serves is unusable: fail closed
            // rather than serve the card another model's state.
            None if active => {
                myna_core::info_log!(
                    "settings",
                    "provider's active model entry is malformed: {entry}"
                );
                return Err(ModelProviderError::Protocol);
            }
            None => continue,
        }
    }
    Ok(parsed)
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
    let failure = value
        .get(wire::FIELD_ERROR_CODE)
        .and_then(Value::as_str)
        .map(|code| {
            if code == wire::ERROR_REMOVE_FAILED {
                ModelFailure::Remove
            } else {
                ModelFailure::Install
            }
        });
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
        failure,
        active,
    })
}

fn state_of(state: &str) -> ModelState {
    match state {
        wire::STATE_ABSENT => ModelState::Absent,
        wire::STATE_DOWNLOADING => ModelState::Downloading,
        wire::STATE_INSTALLING => ModelState::Installing,
        wire::STATE_REMOVING => ModelState::Removing,
        wire::STATE_READY => ModelState::Ready,
        wire::STATE_ERROR => ModelState::Error,
        _ => ModelState::Unknown,
    }
}

/// The catalog's served model. The provider marks it active; a single-model
/// catalog without the flag is accepted, but several models with none is not
/// guessed at, and an active entry that cannot be parsed already failed in
/// [`parse_models`].
fn status_from(models: Vec<WireModel>) -> Result<ProviderStatus, ModelProviderError> {
    let active = match models.iter().position(|model| model.active) {
        Some(active) => Some(active),
        None if models.len() <= 1 => Some(0),
        None => {
            myna_core::info_log!(
                "settings",
                "provider listed {} models without an active one",
                models.len()
            );
            return Err(ModelProviderError::Protocol);
        }
    };
    let served = active.and_then(|active| models.get(active));
    Ok(ProviderStatus {
        state: served.map_or(ModelState::Unknown, |model| model.state),
        model: served.map(|model| model.id.clone()),
        // The model RPC names no engine; the provider's `status` command
        // does, and the card does not show one.
        engine: None,
        message: served.and_then(|model| model.message.clone()),
        failure: served.and_then(|model| model.failure),
        models: models
            .into_iter()
            .map(|model| ProviderModel {
                id: model.id,
                name: model.name,
                state: model.state,
                bytes: model.bytes,
                message: model.message,
                failure: model.failure,
            })
            .collect(),
    })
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
        })))
        .expect("status");
        assert_eq!(status.state, ModelState::Ready);
        assert_eq!(status.model.as_deref(), Some("model-fp32"));
        assert_eq!(status.models.len(), 2);
        assert_eq!(status.models[0].state, ModelState::Absent);
    }

    /// A provider with one model does not have to mark it.
    #[test]
    fn a_single_model_stands_in_when_none_is_marked_active() {
        let status = status_from(reply(json!({
            "data": { "models": [
                model("only", "absent", false),
            ]},
        })))
        .expect("status");
        assert_eq!(status.model.as_deref(), Some("only"));
        assert_eq!(status.state, ModelState::Absent);
    }

    /// Several models with none marked is not guessed at: serving the first
    /// would show an inactive model's state as the one dictation runs on.
    #[test]
    fn several_models_without_an_active_one_fail_closed() {
        let models = reply(json!({
            "data": { "models": [
                model("model-int8", "absent", false),
                model("model-fp32", "ready", false),
            ]},
        }));
        assert_eq!(
            status_from(models).err(),
            Some(ModelProviderError::Protocol)
        );
    }

    /// The active model is the one that must be readable; dropping it and
    /// serving an inactive sibling would misreport the card.
    #[test]
    fn a_malformed_active_model_fails_closed() {
        let parsed = parse_models(&json!({
            "data": { "models": [
                { "state": "ready", "active": true },
                model("inactive", "absent", false),
            ]},
        }));
        assert_eq!(parsed.err(), Some(ModelProviderError::Protocol));
    }

    /// An active flag on a readable entry still wins over a sibling; the
    /// inactive one may be malformed without hiding the served model.
    #[test]
    fn a_malformed_inactive_entry_is_dropped() {
        let status = status_from(reply(json!({
            "data": { "models": [
                { "state": "absent", "active": false },
                model("served", "ready", true),
            ]},
        })))
        .expect("status");
        assert_eq!(status.model.as_deref(), Some("served"));
        assert_eq!(status.models.len(), 1);
    }

    #[test]
    fn an_empty_catalog_is_unknown_not_an_error() {
        let status = status_from(reply(json!({
            "data": { "models": [] },
        })))
        .expect("status");
        assert_eq!(status.state, ModelState::Unknown);
        assert_eq!(status.model, None);
        assert_eq!(status.models, Vec::new());
    }

    /// Each in-flight state keeps its own name: removing is not downloading,
    /// and an unknown state is unknown, never ready.
    #[test]
    fn states_keep_the_operation_they_name() {
        let cases = [
            ("absent", ModelState::Absent),
            ("downloading", ModelState::Downloading),
            ("installing", ModelState::Installing),
            ("removing", ModelState::Removing),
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

    /// The asynchronous code a failed removal carries stays distinct, so the
    /// card can call it a removal rather than an install.
    #[test]
    fn an_error_entry_carries_whether_it_was_an_install_or_a_removal() {
        let failed = |code: &str| {
            status_from(reply(json!({
                "data": { "models": [{
                    "id": "model-int8",
                    "name": "Parakeet",
                    "state": "error",
                    "active": true,
                    "error": "snapd said no",
                    "error_code": code,
                }]},
            })))
            .expect("status")
        };
        let install = failed("install_failed");
        assert_eq!(install.state, ModelState::Error);
        assert_eq!(install.failure, Some(ModelFailure::Install));
        assert_eq!(install.message.as_deref(), Some("snapd said no"));
        let remove = failed(wire::ERROR_REMOVE_FAILED);
        assert_eq!(remove.failure, Some(ModelFailure::Remove));
        let uncoded = failed("internal");
        assert_eq!(uncoded.failure, Some(ModelFailure::Install));
    }

    /// A reply that speaks another RPC version is not guessed at.
    #[test]
    fn a_reply_with_another_version_is_a_protocol_error() {
        let accepted = json!({
            "type": wire::REPLY_ACCEPTED,
            "rpc_version": wire::RPC_VERSION,
            "data": {"id": "model-int8", "state": "downloading"},
        });
        assert!(check_rpc_version(&accepted).is_ok());
        let newer = json!({
            "type": wire::REPLY_ACCEPTED,
            "rpc_version": "2",
        });
        assert!(check_rpc_version(&newer).is_err());
        let earlier_draft = json!({"type": wire::REPLY_ACCEPTED});
        assert!(check_rpc_version(&earlier_draft).is_ok());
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
