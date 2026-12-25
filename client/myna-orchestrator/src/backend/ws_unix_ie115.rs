//! IE115-dialect [`BackendClient`] — the OpenAI-Realtime-shaped wire (plan T43),
//! the Rust mirror of Python `myna.core.wire_ie115` and the test client in
//! `server/tests/_ie115_client.py`.
//!
//! Same transport (WebSocket over a Unix socket), different frame vocabulary.
//! The FSM above this is **unchanged** — this is a second backend behind the
//! same [`BackendClient`] trait, which is the whole point of the wire-agnostic
//! FSM (T40). This module and its parity tests define the frame contract.
//!
//! Client→server: `session.update` (nested config) up front, then PCM as raw
//! binary frames, then `input_audio_buffer.commit` at end-of-audio.
//! A session with keywords first reads the `session.created` greeting and
//! sends them only if its transcription defaults list `keywords`.
//! Server→client: `session.created`/`session.updated` (ignored control frames),
//! additive `STATUS{state}` liveness, committed `…transcription.delta` segments
//! (→ `final`), the utterance's `…transcription.completed` (→ `done`, the
//! terminal), and `error`.
//!
//! The server keeps the connection open across commits (`OpenAI` multi-commit
//! shape, decided 2026-07-06); this client uses one commit per connection and
//! closes after its `completed` arrives. A close *before* the terminal ends the
//! event stream without one, which the FSM maps to a `connection_closed`
//! failure — never a synthesised `done` (a dead server must not read as a
//! successful, possibly truncated, utterance).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::{SinkExt, StreamExt};
use myna_core::{
    ErrorData, PHASE_PREPARING, PHASE_READY, PHASE_TRANSCRIBING, Progress, SessionConfig,
    TranscriptionEvent, TranscriptionFinal,
};
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

use super::transport::{self, Dialect};
use super::{BackendClient, BackendError, BackendHandle, Outbound};

const OUTBOUND_CAPACITY: usize = 16;
const EVENT_CAPACITY: usize = 64;
/// How long a session with keywords waits for the server's greeting. IE115
/// servers send it on connect, so this only bounds one that never does.
const GREETING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

// IE115 frame type strings.
const SESSION_CREATED: &str = "session.created";
const SESSION_UPDATE: &str = "session.update";
const INPUT_AUDIO_COMMIT: &str = "input_audio_buffer.commit";
const INPUT_AUDIO_CLEAR: &str = "input_audio_buffer.clear";
const STATUS_EVENT: &str = "status";
const TRANSCRIPTION_DELTA: &str = "conversation.item.input_audio_transcription.delta";
/// The language the server heard, on a `delta` or `completed` frame that
/// names one.
fn heard_language(frame: &Value) -> Option<String> {
    frame
        .get("language")
        .and_then(Value::as_str)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
}

/// Timed word or segment spans carried on an IE115 `delta` or `completed`
/// frame when the session asked for `timestamp_granularity`.
fn parse_segments(frame: &Value) -> Vec<myna_core::Segment> {
    let Some(items) = frame.get("segments").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let start = item.get("start")?.as_f64()?;
            let end = item.get("end")?.as_f64()?;
            let text = item.get("text")?.as_str()?.to_owned();
            let score = item.get("score").and_then(Value::as_f64);
            Some(myna_core::Segment {
                start,
                end,
                text,
                score,
            })
        })
        .collect()
}

const TRANSCRIPTION_COMPLETED: &str = "conversation.item.input_audio_transcription.completed";
const ERROR: &str = "error";

/// Connects to an IE115-speaking server on a Unix socket.
#[derive(Debug)]
pub struct WsUnixIe115Backend {
    socket_path: std::path::PathBuf,
    hurry: Option<Arc<AtomicBool>>,
}

impl WsUnixIe115Backend {
    pub fn new(socket_path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            hurry: None,
        }
    }

    /// End the audio with `drop_queued` once `hurry` is set: the server
    /// finishes what it already holds and drops the audio still queued
    /// behind it, in place of recognising all of it first.
    #[must_use]
    pub fn hurried_by(mut self, hurry: Arc<AtomicBool>) -> Self {
        self.hurry = Some(hurry);
        self
    }
}

/// Build the IE115 `session.update` frame from a flat [`SessionConfig`] (mirror
/// of Python `session_config_to_ie115`).
fn session_update_frame(config: &SessionConfig, model: Option<&str>) -> Value {
    let mut transcription = serde_json::Map::new();
    if let Some(model) = model {
        transcription.insert("model".into(), json!(model));
    }
    if let Some(language) = &config.language {
        transcription.insert("language".into(), json!(language));
    }
    if let Some(prompt) = &config.prompt {
        transcription.insert("prompt".into(), json!(prompt));
    }
    if !config.keywords.is_empty() {
        transcription.insert("keywords".into(), json!(config.keywords));
    }
    if let Some(granularity) = &config.timestamp_granularity {
        transcription.insert("timestamp_granularity".into(), json!(granularity));
    }

    let mut input = serde_json::Map::new();
    input.insert(
        "format".into(),
        json!({ "type": "audio/pcm", "rate": config.audio_format.sample_rate_hz }),
    );
    if !transcription.is_empty() {
        input.insert("transcription".into(), Value::Object(transcription));
    }

    let mut session = serde_json::Map::new();
    session.insert("type".into(), json!("transcription"));
    session.insert("audio".into(), json!({ "input": Value::Object(input) }));
    if let Some(commit) = config.commit {
        session.insert("commit".into(), json!(commit));
    }

    json!({ "type": SESSION_UPDATE, "session": session })
}

/// The server's first text frame, or `None` if it sends none within
/// [`GREETING_TIMEOUT`].
async fn read_greeting<S>(ws: &mut S) -> Option<Value>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    crate::clock::timeout(GREETING_TIMEOUT, async {
        while let Some(Ok(message)) = ws.next().await {
            if let Message::Text(text) = message {
                return serde_json::from_str(&text).ok();
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

/// Whether a `session.created` greeting lists `keywords` among the
/// transcription defaults: how an IE115 server says it takes them.
fn takes_keywords(greeting: &Value) -> bool {
    greeting.get("type").and_then(Value::as_str) == Some(SESSION_CREATED)
        && greeting
            .pointer("/session/audio/input/transcription/keywords")
            .is_some_and(Value::is_array)
}

impl WsUnixIe115Backend {
    /// The `transcription.model` that names the engine `config` wants, read
    /// from what the server lists (its ids are its own, never built here).
    /// None when no engine is wanted, and when the server lists none such:
    /// the choice is then the server's, as it was before engines.
    async fn pair_for(&self, config: &SessionConfig) -> Option<String> {
        let engine = config.engine.as_deref()?;
        let caps = match super::ws_unix::query_capabilities(&self.socket_path).await {
            Ok(caps) => caps,
            Err(e) => {
                myna_core::info_log!("backend", "engine {engine} not asked for: {e}");
                return None;
            }
        };
        let pair = myna_core::capabilities::pair_for_engine(&caps.models, engine);
        if pair.is_none() {
            myna_core::info_log!("backend", "the model offers no {engine} engine here");
        }
        pair.map(str::to_owned)
    }
}

#[async_trait::async_trait]
impl BackendClient for WsUnixIe115Backend {
    async fn open_session(&self, mut config: SessionConfig) -> Result<BackendHandle, BackendError> {
        myna_core::info_log!("backend", "connecting to {}", self.socket_path.display());
        let stream = UnixStream::connect(&self.socket_path).await.map_err(|e| {
            myna_core::info_log!(
                "backend",
                "connect FAILED: {}: {e}",
                self.socket_path.display()
            );
            BackendError::Connect(format!("{}: {e}", self.socket_path.display()))
        })?;
        myna_core::info_log!("backend", "connected to {}", self.socket_path.display());
        let (mut ws, _resp) = tokio_tungstenite::client_async("ws://localhost/", stream)
            .await
            .map_err(|e| super::handshake_failed(&self.socket_path, e))?;

        // IE115 refuses an optional field a server does not support, so
        // keywords go only where the greeting lists them.
        if !config.keywords.is_empty()
            && !read_greeting(&mut ws)
                .await
                .is_some_and(|greeting| takes_keywords(&greeting))
        {
            myna_core::info_log!(
                "backend",
                "vocabulary not sent: the backend does not take keywords"
            );
            config.keywords.clear();
        }

        // Always sent: the server picks the dialect from the first frame.
        let model = self.pair_for(&config).await;
        let frame = session_update_frame(&config, model.as_deref());
        ws.send(Message::text(frame.to_string()))
            .await
            .map_err(|e| BackendError::Transport(e.to_string()))?;

        let (sink, events) = transport::spawn(
            ws,
            Ie115 {
                hurry: self.hurry.clone(),
                cleared: false,
            },
            OUTBOUND_CAPACITY,
            EVENT_CAPACITY,
        );
        // IE115 carries no protocol_version.
        Ok(BackendHandle::new(sink, events, None))
    }
}

/// Decode one IE115 server frame into zero or more internal events (the
/// utterance terminal is a real frame, `completed` → `done`). Control frames
/// (`session.created`/`session.updated`) yield nothing. Mirrors the Python
/// test-side `Ie115Decoder`.
fn decode_frame(value: &Value) -> Vec<TranscriptionEvent> {
    match value.get("type").and_then(Value::as_str) {
        Some(STATUS_EVENT) => {
            let phase = match value.get("state").and_then(Value::as_str) {
                Some("loading") => PHASE_PREPARING,
                Some("ready") => PHASE_READY,
                _ => PHASE_TRANSCRIBING,
            };
            let text = |key| value.get(key).and_then(Value::as_str).map(String::from);
            vec![TranscriptionEvent::Progress(Progress {
                snippet: text("snippet"),
                phase: phase.to_string(),
                warning: text("warning"),
                warning_code: text("warning_code"),
                warning_args: value
                    .get("warning_args")
                    .and_then(Value::as_object)
                    .map(|args| {
                        args.iter()
                            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                            .collect()
                    }),
            })]
        }
        Some(TRANSCRIPTION_DELTA) => {
            // Committed, append-only segment text — the IE115 face of
            // `transcription.final`.
            // Parse disposition field (T12, feature 007); default to committed for backward-compat
            use myna_core::Disposition;
            let text = value
                .get("delta")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let disposition_str = value
                .get("disposition")
                .and_then(Value::as_str)
                .unwrap_or("committed");
            let disposition = if disposition_str == "unstable" {
                Disposition::Unstable
            } else {
                Disposition::Committed
            };
            let segment_index = value
                .get("segment_index")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            vec![TranscriptionEvent::Final(TranscriptionFinal {
                text,
                segments: parse_segments(value),
                disposition,
                segment_index,
                language: heard_language(value),
            })]
        }
        Some(TRANSCRIPTION_COMPLETED) => {
            // The utterance terminal: full transcript for this commit, empty
            // when nobody spoke.
            let text = value
                .get("transcript")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            vec![TranscriptionEvent::Done(TranscriptionFinal {
                text,
                segments: parse_segments(value),
                language: heard_language(value),
                ..Default::default()
            })]
        }
        Some(ERROR) => {
            let err = value.get("error");
            let code = err
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("server_error")
                .to_string();
            let message = err
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            vec![TranscriptionEvent::Error(ErrorData { code, message })]
        }
        _ => {
            // session.created/updated or unknown additive frame
            // T015 (feature 007): session.created may carry a "streaming" field
            // indicating whether the server will emit progressive committed segments.
            // TODO: Parse and expose session.streaming when implementing US1.
            vec![]
        }
    }
}

/// The IE115 framing.
#[derive(Default)]
struct Ie115 {
    hurry: Option<Arc<AtomicBool>>,
    cleared: bool,
}

impl Dialect for Ie115 {
    fn watches_hurry(&self) -> bool {
        self.hurry.is_some()
    }

    fn hurry(&mut self) -> Option<Message> {
        let raised = self.hurry.as_ref()?.load(Ordering::SeqCst);
        if !raised || self.cleared {
            return None;
        }
        self.cleared = true;
        Some(Message::text(
            json!({ "type": INPUT_AUDIO_CLEAR }).to_string(),
        ))
    }

    fn encode(&mut self, item: Outbound) -> Message {
        match item {
            Outbound::Audio(chunk) => Message::binary(chunk.data),
            Outbound::Finish => {
                myna_core::zone::mark("ws.commit_encoded");
                let hurried = self
                    .hurry
                    .as_ref()
                    .is_some_and(|h| h.load(Ordering::SeqCst));
                let commit = if hurried {
                    json!({ "type": INPUT_AUDIO_COMMIT, "drop_queued": true })
                } else {
                    json!({ "type": INPUT_AUDIO_COMMIT })
                };
                Message::text(commit.to_string())
            }
        }
    }

    fn decode(&mut self, text: &str) -> Result<Vec<TranscriptionEvent>, BackendError> {
        let value: Value = serde_json::from_str(text)
            .map_err(|e| BackendError::Transport(format!("bad JSON: {e}")))?;
        let events = decode_frame(&value);
        for event in &events {
            match event {
                TranscriptionEvent::Final(_) => myna_core::zone::mark("ws.final_received"),
                TranscriptionEvent::Done(_) => myna_core::zone::mark("ws.done_received"),
                TranscriptionEvent::Progress(_) | TranscriptionEvent::Error(_) => {}
            }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::Commit;

    #[test]
    fn session_update_carries_nested_config() {
        let cfg = SessionConfig {
            language: Some("en".into()),
            prompt: Some("nouns".into()),
            ..Default::default()
        };
        let frame = session_update_frame(&cfg, None);
        assert_eq!(frame["type"], SESSION_UPDATE);
        // OpenAI's transcription session, not its speech-to-speech one.
        assert_eq!(frame["session"]["type"], "transcription");
        let input = &frame["session"]["audio"]["input"];
        assert_eq!(input["format"]["rate"], 16_000);
        assert_eq!(input["format"]["type"], "audio/pcm");
        assert_eq!(input["transcription"]["language"], "en");
        assert_eq!(input["transcription"]["prompt"], "nouns");
    }

    #[test]
    fn session_update_carries_keywords_only_when_non_empty() {
        let empty = session_update_frame(&SessionConfig::default(), None);
        assert!(
            empty["session"]["audio"]["input"]
                .get("transcription")
                .is_none()
        );

        let cfg = SessionConfig {
            keywords: vec!["kernel".into(), "Siobhan".into()],
            ..Default::default()
        };
        let frame = session_update_frame(&cfg, None);
        assert_eq!(
            frame["session"]["audio"]["input"]["transcription"]["keywords"],
            json!(["kernel", "Siobhan"])
        );
    }

    #[test]
    fn decoder_maps_status_to_progress_phases() {
        let loading = decode_frame(&json!({"type": "status", "state": "loading"}));
        assert!(
            matches!(&loading[0], TranscriptionEvent::Progress(p) if p.phase == PHASE_PREPARING)
        );
        let ready = decode_frame(&json!({"type": "status", "state": "ready"}));
        assert!(matches!(&ready[0], TranscriptionEvent::Progress(p) if p.phase == PHASE_READY));
    }

    #[test]
    fn decoder_keeps_the_warning_arguments() {
        let frame = json!({"type": "status", "state": "transcribing",
            "warning": "x", "warning_code": "unsupported_language",
            "warning_args": {"language": "ko"}});
        let [TranscriptionEvent::Progress(p)] = &decode_frame(&frame)[..] else {
            panic!("one progress event")
        };
        assert_eq!(
            p.warning_args
                .as_ref()
                .and_then(|a| a.get("language"))
                .map(String::as_str),
            Some("ko")
        );
    }

    #[test]
    fn decoder_keeps_a_status_warning_and_its_code() {
        let frame = json!({"type": "status", "state": "ready",
            "warning": "no GPU", "warning_code": "gpu_unavailable"});
        let [TranscriptionEvent::Progress(p)] = &decode_frame(&frame)[..] else {
            panic!("one progress event")
        };
        assert_eq!(p.phase, PHASE_READY);
        assert_eq!(p.warning.as_deref(), Some("no GPU"));
        assert_eq!(p.warning_code.as_deref(), Some("gpu_unavailable"));
    }

    #[test]
    fn decoder_delta_is_committed_final() {
        let f = decode_frame(&json!({
            "type": TRANSCRIPTION_DELTA, "item_id": "i1", "content_index": 0,
            "delta": "one"
        }));
        assert!(matches!(&f[0], TranscriptionEvent::Final(t) if t.text == "one"));
    }

    #[test]
    fn decoder_completed_is_the_terminal_done() {
        let done = decode_frame(&json!({
            "type": TRANSCRIPTION_COMPLETED, "item_id": "i1", "content_index": 0,
            "transcript": "one two"
        }));
        assert!(matches!(&done[0], TranscriptionEvent::Done(t) if t.text == "one two"));
        assert!(done[0].is_terminal());
    }

    #[test]
    fn the_language_a_frame_names_reaches_the_event() {
        let named = decode_frame(&json!({
            "type": TRANSCRIPTION_DELTA, "item_id": "i1", "content_index": 0,
            "delta": "hola", "language": "es"
        }));
        assert!(
            matches!(&named[0], TranscriptionEvent::Final(f) if f.language.as_deref() == Some("es"))
        );
        let done = decode_frame(&json!({
            "type": TRANSCRIPTION_COMPLETED, "item_id": "i1", "content_index": 0,
            "transcript": "hola", "language": "es"
        }));
        assert!(
            matches!(&done[0], TranscriptionEvent::Done(t) if t.language.as_deref() == Some("es"))
        );
        let silent = decode_frame(&json!({
            "type": TRANSCRIPTION_COMPLETED, "item_id": "i1", "content_index": 0,
            "transcript": "hola"
        }));
        assert!(matches!(&silent[0], TranscriptionEvent::Done(t) if t.language.is_none()));
    }

    #[test]
    fn an_empty_completed_is_still_the_terminal() {
        // Our server sends one when the user committed without saying
        // anything; a session that ignored it would hang.
        let done = decode_frame(&json!({
            "type": TRANSCRIPTION_COMPLETED, "item_id": "i1", "content_index": 0,
            "transcript": ""
        }));
        assert!(matches!(&done[0], TranscriptionEvent::Done(t) if t.text.is_empty()));
        assert!(done[0].is_terminal());
    }

    #[test]
    fn decoder_error_is_terminal() {
        let e = decode_frame(&json!({
            "type": ERROR, "error": {"type": "server_error", "code": "server_error", "message": "boom"}
        }));
        assert!(matches!(&e[0], TranscriptionEvent::Error(err) if err.code == "server_error"));
        assert!(e[0].is_terminal());
    }

    #[test]
    fn audio_is_framed_as_binary_and_the_commit_as_text() {
        let chunk = myna_core::PcmChunk::new(vec![1u8, 2, 3, 4], myna_core::AudioFormat::default());
        assert_eq!(
            Ie115::default().encode(Outbound::Audio(chunk)),
            Message::binary(vec![1u8, 2, 3, 4])
        );
        let Message::Text(text) = Ie115::default().encode(Outbound::Finish) else {
            panic!("commit must be a text frame");
        };
        let commit: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(commit["type"], INPUT_AUDIO_COMMIT);
    }

    #[test]
    fn a_hurried_commit_asks_the_server_to_drop_what_is_queued() {
        let hurry = Arc::new(AtomicBool::new(false));
        let mut dialect = Ie115 {
            hurry: Some(Arc::clone(&hurry)),
            ..Ie115::default()
        };
        let commit = |d: &mut Ie115| {
            let Message::Text(text) = d.encode(Outbound::Finish) else {
                panic!("commit must be a text frame");
            };
            serde_json::from_str::<Value>(&text).unwrap()
        };
        assert_eq!(commit(&mut dialect).get("drop_queued"), None);
        hurry.store(true, Ordering::SeqCst);
        assert_eq!(commit(&mut dialect)["drop_queued"], true);
    }

    #[test]
    fn a_stop_clears_the_servers_queue_once_even_after_the_commit() {
        let hurry = Arc::new(AtomicBool::new(false));
        let mut dialect = Ie115 {
            hurry: Some(Arc::clone(&hurry)),
            ..Ie115::default()
        };
        assert!(dialect.watches_hurry());
        assert!(dialect.hurry().is_none());
        hurry.store(true, Ordering::SeqCst);
        let Some(Message::Text(text)) = dialect.hurry() else {
            panic!("a stop is a text frame");
        };
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap()["type"],
            INPUT_AUDIO_CLEAR
        );
        assert!(dialect.hurry().is_none(), "once");
        assert!(!Ie115::default().watches_hurry());
    }

    #[test]
    fn a_greeting_listing_keywords_takes_them() {
        let greeting = |transcription: Value| {
            json!({"type": "session.created",
                   "session": {"audio": {"input": {"transcription": transcription}}}})
        };
        assert!(takes_keywords(&greeting(json!({"keywords": []}))));
        assert!(!takes_keywords(&greeting(json!({"model": "whisper"}))));
        assert!(!takes_keywords(&greeting(json!({"keywords": null}))));
        assert!(!takes_keywords(
            &json!({"type": "session.updated", "session": {"audio": {"input": {"transcription": {"keywords": []}}}}})
        ));
    }

    #[test]
    fn session_update_carries_timestamp_granularity_only_when_set() {
        let empty = session_update_frame(&SessionConfig::default(), None);
        assert!(
            empty["session"]["audio"]["input"]
                .get("transcription")
                .is_none()
        );

        let cfg = SessionConfig {
            timestamp_granularity: Some("word".into()),
            ..Default::default()
        };
        let frame = session_update_frame(&cfg, None);
        assert_eq!(
            frame["session"]["audio"]["input"]["transcription"]["timestamp_granularity"],
            json!("word")
        );
    }

    #[test]
    fn session_update_carries_when_to_commit_only_when_set() {
        let session = |commit| {
            let cfg = SessionConfig {
                commit,
                ..Default::default()
            };
            session_update_frame(&cfg, None)["session"].clone()
        };
        assert!(session(None).get("commit").is_none());
        assert_eq!(session(Some(Commit::End))["commit"], json!("end"));
        assert_eq!(session(Some(Commit::Early))["commit"], json!("early"));
    }

    #[test]
    fn decoder_keeps_segments_on_delta_and_completed() {
        let segs = json!([
            {"start": 0.1, "end": 0.4, "text": "hello", "score": 0.95},
            {"start": 0.45, "end": 0.8, "text": "world"}
        ]);
        let delta = decode_frame(&json!({
            "type": TRANSCRIPTION_DELTA, "item_id": "i1", "content_index": 0,
            "delta": "hello world", "segments": segs
        }));
        let [TranscriptionEvent::Final(f)] = &delta[..] else {
            panic!("expected Final");
        };
        assert_eq!(f.segments.len(), 2);
        assert_eq!(f.segments[0].text, "hello");
        assert_eq!(f.segments[0].start, 0.1);
        assert_eq!(f.segments[0].end, 0.4);
        assert_eq!(f.segments[0].score, Some(0.95));
        assert_eq!(f.segments[1].text, "world");
        assert_eq!(f.segments[1].score, None);

        let done = decode_frame(&json!({
            "type": TRANSCRIPTION_COMPLETED, "item_id": "i1", "content_index": 0,
            "transcript": "hello world", "segments": segs
        }));
        let [TranscriptionEvent::Done(d)] = &done[..] else {
            panic!("expected Done");
        };
        assert_eq!(d.segments.len(), 2);
        assert_eq!(d.segments[1].end, 0.8);
    }

    #[test]
    fn decoder_ignores_control_frames() {
        assert_eq!(
            decode_frame(&json!({"type": "session.created", "session": {}})),
            <[TranscriptionEvent; 0]>::default()
        );
        assert_eq!(
            decode_frame(&json!({"type": "session.updated", "session": {}})),
            <[TranscriptionEvent; 0]>::default()
        );
        // The commit acknowledgement (server-side conformance, 2026-09-13)
        // names the item, but carries no transcript: still a control frame.
        assert_eq!(
            decode_frame(
                &json!({"type": "input_audio_buffer.committed", "event_id": "e", "item_id": "i1"})
            ),
            <[TranscriptionEvent; 0]>::default()
        );
    }
}
