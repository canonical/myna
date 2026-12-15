//! Setup state for Myna Settings: the model is ready and the portal owns the
//! dictation shortcut.
//!
//! The daemon derives the state from the provider's `models.list` RPC and the
//! portal marker, so Settings cannot show a stale state when the model is
//! removed or the shortcut is lost. Dictation is not gated on it: a desktop
//! custom shortcut or `myna.toggle` already means the user has a working key,
//! and a missing model is reported by the backend on the press.

use std::path::Path;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use myna_orchestrator::backend::share::BackendSocket;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

use crate::shortcut::portal::ShortcutStatus;

/// How long the setup poll waits for a local provider answer.
const MODEL_TIMEOUT: Duration = Duration::from_millis(2_500);

/// What `com.canonical.Myna.Dictation.Setup` carries as JSON.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupReport {
    pub model_ready: bool,
    pub shortcut: String,
    pub complete: bool,
}

pub fn report(model_ready: bool, shortcut: ShortcutStatus) -> SetupReport {
    let shortcut = shortcut.as_str().to_owned();
    SetupReport {
        model_ready,
        complete: model_ready && shortcut == "bound",
        shortcut,
    }
}

pub fn report_json(model_ready: bool, shortcut: ShortcutStatus) -> String {
    match serde_json::to_string(&report(model_ready, shortcut)) {
        Ok(json) => json,
        Err(error) => {
            myna_core::dbg_log!("setup", "cannot serialize Setup report: {error}");
            String::new()
        }
    }
}

/// Whether the connected speech provider has an active, ready model.
pub async fn model_ready(backend: &BackendSocket) -> bool {
    let Ok(provider) = backend.resolve() else {
        return false;
    };
    match tokio::time::timeout(MODEL_TIMEOUT, query_model_ready(&provider.socket)).await {
        Ok(Some(ready)) => ready,
        // A running provider that does not speak the model RPC (the fake
        // backend, or an older release) is not reported as missing; its
        // session contract answers for itself on the press.
        Ok(None) | Err(_) => true,
    }
}

async fn query_model_ready(socket: &Path) -> Option<bool> {
    let stream = UnixStream::connect(socket).await.ok()?;
    let (mut ws, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
        .await
        .ok()?;
    // The session greeting comes first; the model list follows our request.
    let _greeting = next_text(&mut ws).await?;
    let request = serde_json::json!({
        "type": "models.list",
        "rpc_version": "1",
    });
    ws.send(Message::text(request.to_string())).await.ok()?;
    loop {
        let text = next_text(&mut ws).await?;
        let Ok(reply) = serde_json::from_str::<Value>(&text) else {
            return None;
        };
        match reply.get("type").and_then(Value::as_str) {
            Some("models" | "models.status") => return Some(active_model_ready(&reply)),
            Some("provider.error") => return Some(false),
            _ => continue,
        }
    }
}

async fn next_text(ws: &mut tokio_tungstenite::WebSocketStream<UnixStream>) -> Option<String> {
    loop {
        match ws.next().await? {
            Ok(Message::Text(text)) => return Some(text.to_string()),
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

fn active_model_ready(reply: &Value) -> bool {
    let models = reply
        .get("data")
        .and_then(|data| data.get("models"))
        .or_else(|| reply.get("models"))
        .and_then(Value::as_array);
    let Some(models) = models else {
        return false;
    };
    let active: Vec<&Value> = models
        .iter()
        .filter(|model| model.get("active").and_then(Value::as_bool) == Some(true))
        .collect();
    let served = match active.as_slice() {
        [only] => Some(*only),
        [] if models.len() == 1 => models.first(),
        _ => None,
    };
    served.and_then(|model| model.get("state").and_then(Value::as_str)) == Some("ready")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_served_ready_model_counts() {
        let ready = serde_json::json!({
            "type": "models",
            "data": {"models": [
                {"id": "int8", "state": "ready", "active": true},
                {"id": "fp32", "state": "absent", "active": false}
            ]}
        });
        assert!(active_model_ready(&ready));
        let absent = serde_json::json!({
            "type": "models",
            "data": {"models": [{"id": "int8", "state": "absent", "active": true}]}
        });
        assert!(!active_model_ready(&absent));
        let single = serde_json::json!({
            "type": "models",
            "models": [{"id": "int8", "state": "ready"}]
        });
        assert!(active_model_ready(&single));
        let ambiguous = serde_json::json!({
            "type": "models",
            "data": {"models": [
                {"id": "a", "state": "ready"},
                {"id": "b", "state": "absent"}
            ]}
        });
        assert!(!active_model_ready(&ambiguous));
    }

    #[test]
    fn setup_is_complete_only_with_model_and_bound_shortcut() {
        assert!(report(true, ShortcutStatus::Bound).complete);
        assert!(!report(false, ShortcutStatus::Bound).complete);
        assert!(!report(true, ShortcutStatus::Unbound).complete);
        assert!(!report(true, ShortcutStatus::Pending).complete);
    }
}
