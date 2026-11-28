//! The active chain, run on each piece of text bound for the field.
//!
//! What the connected providers serve is asked again at every press, in the
//! background, and each piece is routed afresh through what was found, so
//! installing a model changes the next dictation without a restart.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use myna_core::chains::Chain;
use myna_core::text::{self, Outcome, Step, Tongue};

use super::check;
use super::providers::{self, Catalog};
use super::wire::{self, Call};
use crate::live::Live;

/// How long one step may take, all its models together.
pub const STEP_BUDGET: Duration = Duration::from_millis(1000);
const WARM_WITHIN: Duration = Duration::from_secs(30);

/// Turns heard text into the text to type.
#[async_trait]
pub trait Processor: Send {
    /// A dictation is starting.
    fn prepare(&mut self) {}

    /// Whether text must be held back from the field until processed, as of
    /// the last `prepare`.
    fn holds(&self) -> bool {
        false
    }

    /// Never fails: a step that cannot run, is too slow or answers nonsense
    /// passes its input on, so a dictation is never lost to processing.
    async fn process(&mut self, text: String) -> String;
}

/// Types what was heard.
pub struct Unprocessed;

#[async_trait]
impl Processor for Unprocessed {
    async fn process(&mut self, text: String) -> String {
        text
    }
}

pub struct Pipeline {
    chain: tokio::sync::watch::Receiver<Option<Chain>>,
    language: Live<Option<String>>,
    sockets: Box<dyn Fn() -> Vec<PathBuf> + Send>,
    catalog: std::sync::Arc<tokio::sync::watch::Sender<Catalog>>,
    /// The chain and language as the dictation started: a switch applies
    /// from the next dictation.
    started: (Option<Chain>, Option<String>),
}

impl Pipeline {
    /// `sockets` lists the connected text providers when asked.
    pub fn new(
        chain: tokio::sync::watch::Receiver<Option<Chain>>,
        language: Live<Option<String>>,
        sockets: impl Fn() -> Vec<PathBuf> + Send + 'static,
    ) -> Self {
        let mut pipeline = Self {
            chain,
            language,
            sockets: Box::new(sockets),
            catalog: std::sync::Arc::new(tokio::sync::watch::Sender::new(Catalog::default())),
            started: (None, None),
        };
        pipeline.prepare();
        pipeline
    }

    /// What the providers served when last asked, and each change.
    pub fn catalog(&self) -> tokio::sync::watch::Receiver<Catalog> {
        self.catalog.subscribe()
    }
}

/// The steps of `chain` that are on, as the solver reads them.
pub fn steps(chain: &Chain) -> Vec<Step> {
    let on = chain.steps.iter().filter(|step| step.on);
    on.map(|step| Step {
        task: step.task.clone(),
        to: step.params.get("to").map(|to| Tongue::parse(to)),
    })
    .collect()
}

/// The runnable steps, each the indices of its models in `catalog`.
fn plan(chain: &Chain, language: Option<&str>, catalog: &Catalog) -> Vec<Vec<usize>> {
    let input = myna_core::language::dictated(language);
    text::solve(&steps(chain), &input, &catalog.implementations)
        .into_iter()
        .filter_map(|outcome| match outcome {
            Outcome::Runs {
                hops,
                installed: true,
                ..
            } => Some(hops.iter().map(|h| h.implementation).collect()),
            _ => None,
        })
        .collect()
}

#[async_trait]
impl Processor for Pipeline {
    fn prepare(&mut self) {
        self.started = (self.chain.borrow().clone(), self.language.get());
        let (sockets, catalog) = ((self.sockets)(), self.catalog.clone());
        let (chain, language) = self.started.clone();
        tokio::spawn(async move {
            let found = providers::scan(&sockets).await;
            catalog.send_if_modified(|was| {
                let changed = *was != found;
                *was = found.clone();
                changed
            });
            let Some(chain) = chain else { return };
            for i in plan(&chain, language.as_deref(), &found).concat() {
                let model = &found.models[i];
                let call = Call::Warm {
                    model: &model.id,
                    task: &model.task,
                    params: &model.params,
                };
                if let Err(e) = wire::ask(&model.socket, call, WARM_WITHIN).await {
                    myna_core::info_log!("process", "{} not warmed: {e}", model.id);
                }
            }
        });
    }

    fn holds(&self) -> bool {
        self.started
            .0
            .as_ref()
            .is_some_and(|chain| chain.steps.iter().any(|s| s.on))
    }

    async fn process(&mut self, text: String) -> String {
        let (Some(chain), language) = &self.started else {
            return text;
        };
        let catalog = self.catalog.borrow().clone();
        let mut text = text;
        for models in plan(chain, language.as_deref(), &catalog) {
            if let Some(answer) = run(&catalog, &models, &text).await {
                text = answer;
            }
        }
        text
    }
}

/// One step through its models, all or nothing, each answer checked by its
/// class against the text it was given.
async fn run(catalog: &Catalog, models: &[usize], text: &str) -> Option<String> {
    let deadline = Instant::now() + STEP_BUDGET;
    let mut text = text.to_owned();
    for &i in models {
        let (imp, model) = (&catalog.implementations[i], &catalog.models[i]);
        let left = deadline.saturating_duration_since(Instant::now());
        let call = Call::Run {
            model: &model.id,
            task: &model.task,
            params: &model.params,
            text: &text,
            deadline_ms: u64::try_from(left.as_millis()).unwrap_or(u64::MAX),
        };
        // Counts and kinds only: never a word of the text or the answer.
        let skipped = match wire::ask(&model.socket, call, left).await {
            Ok(Some(answer)) => match check::verdict(imp.class, &text, &answer) {
                Ok(()) => {
                    text = answer;
                    continue;
                }
                Err(why) => format!("{why:?}"),
            },
            Ok(None) => "no text".into(),
            Err(wire::WireError::Refused(_)) => "refused".into(),
            Err(e) => e.to_string(),
        };
        myna_core::info_log!(
            "process",
            "{} skipped: {skipped} ({} chars)",
            model.task,
            text.chars().count()
        );
        return None;
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::chains::ChainStep;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    /// A provider of one English cleanup model that answers every run with
    /// `answer`.
    fn provider(name: &str, answer: &'static str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-pipeline-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let reply = if line.contains("capabilities") {
                    r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]}}]}"#.to_owned()
                } else {
                    serde_json::json!({ "text": answer }).to_string()
                };
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        path
    }

    async fn pipeline(socket: Option<PathBuf>, steps: Vec<ChainStep>) -> Pipeline {
        let chain = Chain {
            id: "c".into(),
            name: "C".into(),
            steps,
        };
        let (_, chain) = tokio::sync::watch::channel(Some(chain));
        let mut pipeline = Pipeline::new(chain, Live::new(Some("en".into())), move || {
            socket.iter().cloned().collect()
        });
        pipeline.prepare();
        let found = pipeline.catalog();
        for _ in 0..200 {
            if !found.borrow().models.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        pipeline
    }

    #[tokio::test]
    async fn a_checked_answer_is_typed_and_a_bad_one_is_not() {
        let tidy = vec![ChainStep::new("text.cleanup")];
        let mut good = pipeline(Some(provider("good", "So we go.")), tidy.clone()).await;
        assert!(good.holds());
        assert_eq!(good.process("um so we go".into()).await, "So we go.");
        let mut bad = pipeline(Some(provider("bad", "So we leave.")), tidy).await;
        assert_eq!(bad.process("um so we go".into()).await, "um so we go");
    }

    #[tokio::test]
    async fn without_a_model_or_with_the_step_off_text_passes_as_heard() {
        let mut none = pipeline(None, vec![ChainStep::new("text.cleanup")]).await;
        assert_eq!(none.process("um hi".into()).await, "um hi");
        let off = vec![ChainStep {
            on: false,
            ..ChainStep::new("text.cleanup")
        }];
        let mut off = pipeline(Some(provider("off", "hi")), off).await;
        assert!(!off.holds());
        assert_eq!(off.process("um hi".into()).await, "um hi");
    }
}
