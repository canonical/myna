//! The daemon's side of `myna-text-v1` (`myna_core::text_wire`): one call
//! per connection, bounded in time.

use std::path::Path;
use std::time::Duration;

use myna_core::text_wire::{Call, Capabilities, Reply, PROTOCOL};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("provider unavailable: {0}")]
    Unavailable(String),
    #[error("provider refused: {0}")]
    Refused(String),
    #[error("provider timed out")]
    TimedOut,
}

async fn call(path: &Path, call: &Call, within: Duration) -> Result<String, WireError> {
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

pub async fn capabilities(path: &Path, within: Duration) -> Result<Capabilities, WireError> {
    let line = call(path, &Call::Capabilities, within).await?;
    match serde_json::from_str::<Capabilities>(&line) {
        Ok(caps) if caps.protocol == PROTOCOL => Ok(caps),
        _ => Err(WireError::Refused("not a myna-text-v1 provider".into())),
    }
}

/// A `warm` or `run`, and the text it answered with, if any.
pub async fn ask(
    path: &Path,
    request: Call,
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
        let models = capabilities(&path, Duration::from_secs(1))
            .await
            .unwrap()
            .models;
        assert_eq!(
            (models[0].id.as_str(), models[0].class.as_str()),
            ("t", "edit")
        );

        let run = |path| async move {
            let call = Call::Run {
                model: "t".into(),
                task: "text.cleanup".into(),
                params: Default::default(),
                text: "um hi".into(),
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
