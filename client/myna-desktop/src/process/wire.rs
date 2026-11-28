//! `myna-text-v1`: one JSON object per line each way over a text model
//! provider's Unix socket. The daemon picks the model by an id from the
//! provider's own capabilities; the provider only runs it. A failed call's
//! reason may quote the dictation, so callers keep it out of logs.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

pub const PROTOCOL: &str = "myna-text-v1";

/// What the daemon asks of a provider.
#[derive(Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Call<'a> {
    Capabilities,
    /// Load `model` so the first `run` does not pay for it.
    Warm {
        model: &'a str,
        task: &'a str,
        params: &'a BTreeMap<String, String>,
    },
    Run {
        model: &'a str,
        task: &'a str,
        params: &'a BTreeMap<String, String>,
        text: &'a str,
        deadline_ms: u64,
    },
}

#[derive(Debug, Deserialize)]
pub struct Capabilities {
    pub protocol: String,
    #[serde(default)]
    pub models: Vec<Capability>,
}

/// One model of a provider, as its manifest declares it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Capability {
    pub id: String,
    pub task: String,
    /// `edit`, `translate` or `transcode`; a class this client does not
    /// know leaves the model unused.
    #[serde(default)]
    pub class: String,
    /// The values each parameter may take: `language` the text it reads,
    /// `to` what it writes.
    #[serde(default)]
    pub covers: BTreeMap<String, Vec<String>>,
    pub latency_ms: Option<u32>,
    /// 0 to 1, the provider's own estimate.
    pub quality: Option<f64>,
}

#[derive(Deserialize)]
struct Reply {
    text: Option<String>,
    error: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("provider unavailable: {0}")]
    Unavailable(String),
    #[error("provider refused: {0}")]
    Refused(String),
    #[error("provider timed out")]
    TimedOut,
}

async fn call(path: &Path, call: &Call<'_>, within: Duration) -> Result<String, WireError> {
    let mut line = serde_json::to_string(call).expect("a call serialises");
    line.push('\n');
    let io = async {
        let (read, mut write) = UnixStream::connect(path).await?.into_split();
        write.write_all(line.as_bytes()).await?;
        let mut reply = String::new();
        BufReader::new(read).read_line(&mut reply).await?;
        Ok::<_, std::io::Error>(reply)
    };
    match tokio::time::timeout(within, io).await {
        Ok(reply) => reply.map_err(|e| WireError::Unavailable(e.to_string())),
        Err(_) => Err(WireError::TimedOut),
    }
}

fn answer(line: &str) -> Result<Option<String>, WireError> {
    let reply: Reply =
        serde_json::from_str(line).map_err(|_| WireError::Refused("unreadable reply".into()))?;
    match reply.error {
        Some(error) => Err(WireError::Refused(error)),
        None => Ok(reply.text),
    }
}

pub async fn capabilities(path: &Path, within: Duration) -> Result<Vec<Capability>, WireError> {
    let line = call(path, &Call::Capabilities, within).await?;
    match serde_json::from_str::<Capabilities>(&line) {
        Ok(caps) if caps.protocol == PROTOCOL => Ok(caps.models),
        _ => Err(WireError::Refused("not a myna-text-v1 provider".into())),
    }
}

/// A `warm` or `run`, and the text it answered with, if any.
pub async fn ask(
    path: &Path,
    request: Call<'_>,
    within: Duration,
) -> Result<Option<String>, WireError> {
    answer(&call(path, &request, within).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    /// A provider that answers every line with `reply`, once per connection.
    fn provider(reply: &'static str) -> (std::path::PathBuf, tokio::task::JoinHandle<()>) {
        let dir = std::env::temp_dir().join(format!("myna-wire-{}-{reply:.8}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        (path, task)
    }

    #[tokio::test]
    async fn capabilities_and_answers_come_back_and_refusals_are_errors() {
        let (path, _p) = provider(
            r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]}}]}"#,
        );
        let models = capabilities(&path, Duration::from_secs(1)).await.unwrap();
        assert_eq!(
            (models[0].id.as_str(), models[0].class.as_str()),
            ("t", "edit")
        );

        let params = &BTreeMap::new();
        let run = |path| async move {
            let call = Call::Run {
                model: "t",
                task: "text.cleanup",
                params,
                text: "um hi",
                deadline_ms: 100,
            };
            ask(path, call, Duration::from_secs(1)).await
        };
        let (path, _p) = provider(r#"{"text":"hi"}"#);
        assert_eq!(run(&path).await.unwrap().as_deref(), Some("hi"));
        let (path, _p) = provider(r#"{"error":"no"}"#);
        assert!(matches!(run(&path).await, Err(WireError::Refused(_))));
        let (path, _p) = provider(r#"{"protocol":"other"}"#);
        assert!(capabilities(&path, Duration::from_secs(1)).await.is_err());
    }
}
