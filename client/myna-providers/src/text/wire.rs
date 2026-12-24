//! The daemon's side of `myna-text-v1` (`myna_graphs::text_wire`): one call
//! per connection, bounded in time.

use std::path::Path;
use std::time::Duration;

use myna_graphs::text_wire::{Call, Capabilities, PROTOCOL, Reply, StepProgress};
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

/// What a `run` answered with: its text, and any spoken command phrases that
/// fired while producing it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub text: String,
    pub fired: Vec<String>,
}

/// The reply line that ends the call; the lines of progress before it go
/// to `report`.
async fn call(
    path: &Path,
    call: &Call,
    within: Duration,
    report: &mut (dyn FnMut(StepProgress) + Send),
) -> Result<String, WireError> {
    #[expect(
        clippy::expect_used,
        reason = "Call derives Serialize over strings, string-keyed string maps, bools and u64 only"
    )]
    let mut line = serde_json::to_string(call).expect("a call serialises");
    line.push('\n');
    let io = async {
        let (read, mut write) = UnixStream::connect(path).await?.into_split();
        write.write_all(line.as_bytes()).await?;
        let mut read = BufReader::new(read);
        loop {
            let mut reply = String::new();
            if read.read_line(&mut reply).await? == 0 {
                return Ok::<_, std::io::Error>(reply);
            }
            match serde_json::from_str::<Reply>(&reply) {
                Ok(Reply {
                    progress: Some(step),
                    text: None,
                    error: None,
                    ..
                }) => report(step),
                _ => return Ok(reply),
            }
        }
    };
    match myna_orchestrator::clock::timeout(within, io).await {
        Ok(reply) => reply.map_err(|e| WireError::Unavailable(e.to_string())),
        Err(_) => Err(WireError::TimedOut),
    }
}

fn answer(line: &str) -> Result<Option<Answer>, WireError> {
    let reply: Reply = serde_json::from_str(line)
        .map_err(|err| WireError::Refused(format!("unreadable reply: {err}")))?;
    match reply.error {
        Some(error) => Err(WireError::Refused(error)),
        None => Ok(reply.text.map(|text| Answer {
            text,
            fired: reply.fired,
        })),
    }
}

pub async fn capabilities(path: &Path, within: Duration) -> Result<Capabilities, WireError> {
    let line = call(path, &Call::Capabilities, within, &mut |_| {}).await?;
    match serde_json::from_str::<Capabilities>(&line) {
        Ok(caps) if caps.protocol == PROTOCOL => Ok(caps),
        _ => Err(WireError::Refused("not a myna-text-v1 provider".into())),
    }
}

/// A `warm` or `run`, and what it answered with, if any.
pub async fn ask(
    path: &Path,
    request: Call,
    within: Duration,
) -> Result<Option<Answer>, WireError> {
    ask_reporting(path, request, within, &mut |_| {}).await
}

/// `ask`, handing what a step says about itself on the way to `report`.
pub async fn ask_reporting(
    path: &Path,
    request: Call,
    within: Duration,
    report: &mut (dyn FnMut(StepProgress) + Send),
) -> Result<Option<Answer>, WireError> {
    answer(&call(path, &request, within, report).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    /// A provider that answers every line with `reply`, once per connection.
    fn provider(reply: &'static str) -> (std::path::PathBuf, tokio::task::JoinHandle<()>) {
        let dir = std::env::temp_dir().join(format!("myna-wire-{}-{reply:.8}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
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
                params: std::collections::BTreeMap::default(),
                options: std::collections::BTreeMap::default(),
                text: "um hi".into(),
                deadline_ms: 100,
                progress: false,
            };
            ask(path, call, Duration::from_secs(1)).await
        };
        let (path, _p) = provider(r#"{"text":"hi"}"#);
        assert_eq!(
            run(&path).await.unwrap(),
            Some(Answer {
                text: "hi".into(),
                fired: Vec::new(),
            })
        );
        let (path, _p) = provider(r#"{"text":"hi\n","fired":["new line"]}"#);
        assert_eq!(
            run(&path).await.unwrap(),
            Some(Answer {
                text: "hi\n".into(),
                fired: vec!["new line".into()],
            })
        );
        let (path, _p) = provider(r#"{"error":"no"}"#);
        assert!(matches!(run(&path).await, Err(WireError::Refused(_))));
        let (path, _p) = provider(r#"{"protocol":"other"}"#);
        assert!(capabilities(&path, Duration::from_secs(1)).await.is_err());
    }

    #[tokio::test]
    async fn what_a_step_says_on_the_way_is_reported_and_the_last_line_answers() {
        let (path, _p) = provider(
            "{\"progress\":{\"status\":\"Thinking\",\"percent\":10}}\n{\"progress\":{\"status\":\"Waiting\"}}\n{\"text\":\"hi\"}",
        );
        let call = Call::Run {
            model: "t".into(),
            task: "text.cleanup".into(),
            params: std::collections::BTreeMap::default(),
            options: std::collections::BTreeMap::default(),
            text: "um hi".into(),
            deadline_ms: 100,
            progress: true,
        };
        let mut said = Vec::new();
        let answered = ask_reporting(&path, call, Duration::from_secs(1), &mut |s| said.push(s))
            .await
            .unwrap();
        assert_eq!(
            answered,
            Some(Answer {
                text: "hi".into(),
                fired: Vec::new(),
            })
        );
        let statuses: Vec<_> = said
            .iter()
            .map(|s| (s.status.as_str(), s.percent))
            .collect();
        assert_eq!(statuses, [("Thinking", Some(10)), ("Waiting", None)]);
    }
}
