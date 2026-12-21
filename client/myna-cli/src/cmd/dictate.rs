//! `myna dictate`: the microphone through a speech backend and, optionally,
//! a setup's steps, to stdout or the focused field. The daemon's controller
//! runs it, so held text, focus rules and commit coalescing are the same.

use std::io::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use serde_json::json;
use tokio::sync::mpsc;

use myna_audio::{CaptureSource, PipeWireBackend};
use myna_core::provider_trust::ProviderTrust;
use myna_core::{AudioFormat, SessionConfig};
use myna_graphs::graphs::{Graph, Source};
use myna_orchestrator::backend::share::BackendSocket;
use myna_orchestrator::{
    OrchestratorEvent, Trigger, TriggerEdge, WsUnixIe115Backend, run_dictation,
};
use myna_platform_linux::inject::{
    FocusEvent, InjectError, Injector, Target, TextInputCapabilities,
};
use myna_providers::controller::{
    AutoStop, ChannelSink, DesktopController, RunEnd, Session, SessionRun,
};
use myna_providers::indicator::{Indicator, IndicatorState};
use myna_providers::live::Live;
use myna_providers::pipeline::{Pipeline, Processor};
use myna_providers::text;
use myna_settings::Settings;

use super::live;
use crate::cli::{Args, Failure, Outcome, Report};

pub(crate) const USAGE: &str = "\
myna dictate - dictate from the microphone

USAGE:
    myna dictate [--stdout | --inject] [--setup <id>] [options] [--json]

Captures the microphone, streams it to the speech model and writes what was
heard, until Ctrl-C, --seconds, or the silence timeout. Ctrl-C finishes what
was said; a second one quits at once.

OUTPUT:
    --stdout           print the text as it is committed (the default)
    --inject           type it into the field focused when dictation starts,
                       through IBus, on GNOME, Xfce and KDE alike

OPTIONS:
    --setup <id>       run the saved setup's steps on the text (see Settings)
    --target <node>    microphone to capture (`myna devices`), else the
                       setup's, else the default
    --language <code>  spoken language, else the setting
    --seconds <n>      stop after n seconds
    --silence <n>      stop after n seconds of silence, 0 for never (default:
                       the silence timeout setting)
    --socket <path>    the speech backend's socket, else discovered
    --provider-dir <d> where to discover providers (repeatable)

With --json nothing but the final object is printed:
    {\"transcript\", \"output\", \"setup\", \"notice\"}.

The daemon: while it is dictating (its state is not idle) this refuses with
`daemon_busy`. An idle daemon is left alone: it captures only on its
shortcut, so a shortcut pressed during this run starts a second dictation
into the same microphone and input method.
";

/// What the controller told the indicator, kept for the exit status.
#[derive(Default)]
struct Verdict {
    /// The critical error: what the person reads, and the cause behind it.
    failure: Option<(String, String)>,
    detail: String,
    /// A recoverable notice such as "No speech detected".
    notice: Option<String>,
}

type Shared<T> = Arc<Mutex<T>>;

fn locked<T>(shared: &Shared<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Reporter(Shared<Verdict>);

#[async_trait]
impl Indicator for Reporter {
    async fn set_state(&mut self, state: IndicatorState) {
        if let IndicatorState::Error {
            message,
            recoverable,
        } = state
        {
            let mut verdict = locked(&self.0);
            if recoverable {
                verdict.notice = Some(message);
            } else {
                let detail = std::mem::take(&mut verdict.detail);
                verdict.failure = Some((message, detail));
            }
        }
    }

    async fn set_last_error(&mut self, _headline: &str, detail: &str) {
        detail.clone_into(&mut locked(&self.0).detail);
    }
}

/// Press at once, release on the stop signal, then end.
struct OneShot {
    stage: u8,
    stop: Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>,
}

#[async_trait]
impl Trigger for OneShot {
    async fn next_edge(&mut self) -> Option<TriggerEdge> {
        match self.stage {
            0 => {
                self.stage = 1;
                Some(TriggerEdge::Press)
            }
            1 => {
                // Held in `self`: the controller drops this future whenever
                // another event wins its select.
                if let Some(stop) = self.stop.as_mut() {
                    stop.as_mut().await;
                }
                self.stage = 2;
                Some(TriggerEdge::Release)
            }
            _ => None,
        }
    }

    /// The utterance is over however it ended: nothing follows it.
    async fn discard_pending(&mut self) {
        self.stage = 2;
    }
}

/// Where text goes when it is not typed: stdout, as committed.
struct StdoutInjector {
    echo: bool,
}

#[derive(Debug)]
struct StdoutTarget {
    echo: bool,
}

#[async_trait]
impl Injector for StdoutInjector {
    async fn acquire(&mut self) -> Result<Box<dyn Target>, InjectError> {
        Ok(Box::new(StdoutTarget { echo: self.echo }))
    }
}

#[async_trait]
impl Target for StdoutTarget {
    async fn commit(&mut self, text: &str) -> Result<(), InjectError> {
        if self.echo {
            let mut out = std::io::stdout().lock();
            out.write_all(text.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|e| InjectError::Backend(e.to_string()))?;
        }
        Ok(())
    }

    fn focus_events(&self) -> BoxStream<'static, FocusEvent> {
        Box::pin(futures_util::stream::pending())
    }

    async fn release(self: Box<Self>) -> Result<(), InjectError> {
        Ok(())
    }
}

/// An injector that remembers what its targets were given.
struct Recording {
    inner: Box<dyn Injector>,
    text: Shared<String>,
}

#[derive(Debug)]
struct RecordingTarget {
    inner: Box<dyn Target>,
    text: Shared<String>,
}

#[async_trait]
impl Injector for Recording {
    async fn acquire(&mut self) -> Result<Box<dyn Target>, InjectError> {
        let inner = self.inner.acquire().await?;
        Ok(Box::new(RecordingTarget {
            inner,
            text: Arc::clone(&self.text),
        }))
    }

    fn capabilities(&self) -> TextInputCapabilities {
        self.inner.capabilities()
    }

    fn activation(&self) -> myna_platform_linux::inject::Activation {
        self.inner.activation()
    }
}

#[async_trait]
impl Target for RecordingTarget {
    async fn commit(&mut self, text: &str) -> Result<(), InjectError> {
        self.inner.commit(text).await?;
        locked(&self.text).push_str(text);
        Ok(())
    }

    async fn set_preedit(&mut self, text: &str) {
        self.inner.set_preedit(text).await;
    }

    fn char_before_cursor(&self) -> Option<char> {
        self.inner.char_before_cursor()
    }

    fn focus_events(&self) -> BoxStream<'static, FocusEvent> {
        self.inner.focus_events()
    }

    fn activated(&self) {
        self.inner.activated();
    }

    async fn release(self: Box<Self>) -> Result<(), InjectError> {
        self.inner.release().await
    }
}

/// The setup `id` names, from the settings store.
fn setup(settings: &Settings, id: &str) -> Result<Graph, Failure> {
    settings
        .processing
        .graph(id)
        .cloned()
        .ok_or_else(|| Failure::failed("unknown_setup", format!("no setup {id:?} in the settings")))
}

fn pipeline(graph: Graph, language: Option<String>, backend: &BackendSocket) -> Pipeline {
    let dirs = match backend {
        BackendSocket::Search(dirs) => Some(dirs.clone()),
        BackendSocket::Fixed(_) => None,
    };
    let speaker = Arc::new(myna_providers::voice::VoiceSpeech::new(dirs.clone()));
    let mut pipeline = Pipeline::new(
        tokio::sync::watch::channel(None).1,
        Live::new(language),
        Live::new(None),
        move || {
            dirs.as_ref()
                .map(|dirs| text::sources(dirs, ProviderTrust::DIRECTORY))
                .unwrap_or_default()
        },
    )
    .speaker(speaker)
    .per_press(move || Some(graph.clone()));
    pipeline.prepare();
    pipeline
}

fn session(
    socket: std::path::PathBuf,
    config: SessionConfig,
    microphone: Option<String>,
) -> impl FnMut(mpsc::Sender<OrchestratorEvent>) -> Session + Send + 'static {
    move |events| {
        let mut builder = CaptureSource::builder(AudioFormat::default());
        if let Some(node) = &microphone {
            builder = builder.target(node);
        }
        let source = builder.backend(Box::new(PipeWireBackend::new())).build();
        let (stop, stats) = (source.stop_handle(), Some(source.stats()));
        let (socket, config) = (socket.clone(), config.clone());
        let run: SessionRun = Box::pin(async move {
            let backend = WsUnixIe115Backend::new(&socket);
            let mut sink = ChannelSink(events);
            run_dictation(&backend, config, source, &mut sink).await
        });
        Session { run, stop, stats }
    }
}

pub(crate) async fn run(args: &mut Args) -> Outcome {
    let inject = args.flag("--inject");
    if inject && args.flag("--stdout") {
        return Err(Failure::Usage(
            "--stdout and --inject are alternatives".into(),
        ));
    }
    args.flag("--stdout");
    let setup_id = live::value(args, "--setup")?;
    let target = live::value(args, "--target")?;
    let language = live::value(args, "--language")?;
    let limit = live::seconds(args)?;
    let silence = live::value(args, "--silence")?
        .map(|s| {
            s.parse::<u64>().map_err(|e| {
                Failure::Usage(format!("--silence wants whole seconds, not {s} ({e})"))
            })
        })
        .transpose()?;
    let backend = live::backend(args)?;
    if !args.positionals()?.is_empty() {
        return Err(Failure::Usage(USAGE.into()));
    }

    let settings = Settings::load();
    let graph = setup_id
        .as_deref()
        .map(|id| setup(&settings, id))
        .transpose()?;
    let wanted = myna_graphs::graphs::model_provider(
        graph.as_ref().and_then(|g| g.model.provider.clone()),
        settings.speech_model.clone(),
    );
    let socket = live::socket(&backend, wanted.as_deref())?;
    live::refuse_if_daemon_busy().await?;

    let language = language.or_else(|| settings.language.clone());
    let config = SessionConfig {
        language: language.clone(),
        keywords: settings.vocabulary.clone(),
        engine: graph.as_ref().and_then(|g| g.model.engine.clone()),
        ..Default::default()
    };
    let microphone = target.or_else(|| match graph.as_ref().map(|g| &g.source) {
        Some(Source::Mic { node }) => Some(node.clone()),
        _ => None,
    });
    let silence = silence.unwrap_or(u64::from(settings.silence_timeout));

    let verdict = Shared::<Verdict>::default();
    let text = Shared::<String>::default();
    let inner: Box<dyn Injector> = if inject {
        Box::new(myna_platform_linux::inject::for_process())
    } else {
        Box::new(StdoutInjector { echo: !args.json })
    };
    let builder = DesktopController::builder()
        .trigger(OneShot {
            stage: 0,
            stop: Some(live::stop_signal(limit)),
        })
        .injector(Recording {
            inner,
            text: Arc::clone(&text),
        })
        .indicator(Reporter(Arc::clone(&verdict)))
        .session(session(socket, config, microphone))
        .auto_stop(AutoStop::toggle(Duration::from_secs(silence)));
    let mut controller = match graph {
        Some(graph) => builder
            .processor(pipeline(graph, language, &backend))
            .build(),
        None => builder.build(),
    };
    let end = controller.run().await;
    debug_assert_eq!(end, RunEnd::TriggerClosed);

    let verdict = std::mem::take(&mut *locked(&verdict));
    if let Some((headline, detail)) = verdict.failure {
        let message = if detail.is_empty() {
            headline
        } else {
            format!("{headline} ({detail})")
        };
        return Err(Failure::failed("dictation_failed", message));
    }
    let transcript = std::mem::take(&mut *locked(&text));
    if let Some(notice) = &verdict.notice {
        eprintln!("myna dictate: {notice}");
    }
    let echoed = !inject && !args.json && !transcript.is_empty();
    Ok(Report::new(
        if echoed { "\n" } else { "" },
        json!({
            "command": "dictate",
            "output": if inject { "inject" } else { "stdout" },
            "setup": setup_id,
            "transcript": transcript,
            "notice": verdict.notice,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Notify;

    fn trigger(stop: &Arc<Notify>) -> OneShot {
        let stop = Arc::clone(stop);
        OneShot {
            stage: 0,
            stop: Some(Box::pin(async move { stop.notified().await })),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_polled_and_dropped_wait_does_not_release_early() {
        let stop = Arc::new(Notify::new());
        let mut one = trigger(&stop);
        assert_eq!(one.next_edge().await, Some(TriggerEdge::Press));
        // The controller drops this future whenever another event wins.
        let waited = tokio::time::timeout(Duration::from_secs(1), one.next_edge()).await;
        assert!(waited.is_err(), "nothing asked to stop yet");
        let again = tokio::time::timeout(Duration::from_secs(1), one.next_edge()).await;
        assert!(again.is_err(), "the stop was lost with the dropped wait");

        stop.notify_one();
        assert_eq!(one.next_edge().await, Some(TriggerEdge::Release));
        assert_eq!(one.next_edge().await, None);
    }

    #[tokio::test]
    async fn an_utterance_that_ends_by_itself_ends_the_run() {
        let mut one = trigger(&Arc::new(Notify::new()));
        assert_eq!(one.next_edge().await, Some(TriggerEdge::Press));
        one.discard_pending().await;
        assert_eq!(one.next_edge().await, None);
    }
}
