//! `myna captions`: what a source says, as it is said, to stdout.

use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc;

use myna_audio::{CaptureRole, CaptureSource, PipeWireBackend, Target};
use myna_core::{AudioFormat, Commit, SessionConfig};
use myna_graphs::graphs::{Graph, Kind, Source};
use myna_orchestrator::{OrchestratorEvent, WsUnixIe115Backend, run_dictation};
use myna_providers::controller::ChannelSink;
use myna_settings::Settings;

use super::live;
use crate::cli::{Args, Failure, Outcome, Report};

pub(crate) const USAGE: &str = "\
myna captions - live captions

USAGE:
    myna captions [--source <id> | --app <name> | --target <node>] [options] [--json]

Prints what the source says, one committed line at a time, until Ctrl-C or
--seconds. The source is a captions setup (--source), an application's output
(--app, its application name), a PipeWire node (--target), else the default
microphone.

OPTIONS:
    --partial          also print the model's current guess, marked `~`
    --language <code>  spoken language, else the setup's or the setting
    --seconds <n>      stop after n seconds
    --socket <path>    the speech backend's socket, else discovered
    --provider-dir <d> where to discover providers (repeatable)

With --json every line is an object {\"event\": \"committed\" | \"partial\" |
\"end\", \"text\"}; the last, `end`, holds the whole committed text.

The daemon: captions capture beside it, never through it. A captions setup the
daemon has switched on is heard twice, which costs CPU and nothing else.
";

fn emit(json: bool, event: &str, text: &str) {
    if json {
        println!(
            "{}",
            json!({
                "schema_version": crate::cli::SCHEMA_VERSION,
                "command": "captions",
                "event": event,
                "text": text,
            })
        );
    } else if event == "partial" {
        println!("~ {text}");
    } else {
        println!("{text}");
    }
}

/// What the flags say to listen to, and the setup behind it when `--source`
/// names one.
fn listen_to(
    settings: &Settings,
    source_id: Option<&str>,
    app: Option<String>,
    node: Option<String>,
) -> Result<(Option<Target>, Option<Graph>), Failure> {
    let graph = source_id
        .map(|id| {
            settings
                .processing
                .graph(id)
                .filter(|g| g.kind == Kind::Captions)
                .cloned()
                .ok_or_else(|| {
                    Failure::failed("unknown_setup", format!("no captions setup {id:?}"))
                })
        })
        .transpose()?;
    let target = match (&graph, app, node) {
        (Some(graph), ..) => match &graph.source {
            Source::App { name } => Some(Target::app(name)),
            Source::Mic { node } => Some(Target::name(node)),
            Source::DefaultMic | Source::File => None,
        },
        (None, Some(app), _) => Some(Target::app(app)),
        (None, None, Some(node)) => Some(Target::name(node)),
        (None, None, None) => None,
    };
    Ok((target, graph))
}

/// Print what `heard` carries until the session ends; the committed text.
async fn print_events(
    mut heard: mpsc::Receiver<OrchestratorEvent>,
    mut stop: impl Future<Output = ()> + Unpin,
    capture: &myna_orchestrator::StopHandle,
    partial: bool,
    json: bool,
) -> Result<String, Failure> {
    let mut stopped = false;
    let mut said = String::new();
    let mut failure: Option<Failure> = None;
    loop {
        let event = tokio::select! {
            () = &mut stop, if !stopped => {
                stopped = true;
                capture.stop();
                continue;
            }
            event = heard.recv() => event,
        };
        match event {
            Some(OrchestratorEvent::Final(text)) => {
                let text = text.trim();
                if !text.is_empty() {
                    emit(json, "committed", text);
                    if !said.is_empty() {
                        said.push(' ');
                    }
                    said.push_str(text);
                }
            }
            Some(OrchestratorEvent::Unstable(text)) if partial || json => {
                emit(json, "partial", text.trim());
            }
            Some(OrchestratorEvent::Error { failure: f, .. }) => {
                failure = Some(Failure::failed(
                    "captions_failed",
                    format!("{}: {}", f.headline, f.detail),
                ));
            }
            Some(_) => {}
            None => break,
        }
    }
    failure.map_or(Ok(said), Err)
}

pub(crate) async fn run(args: &mut Args) -> Outcome {
    let source_id = live::value(args, "--source")?;
    let app = live::value(args, "--app")?;
    let node = live::value(args, "--target")?;
    if [&source_id, &app, &node]
        .iter()
        .filter(|v| v.is_some())
        .count()
        > 1
    {
        return Err(Failure::Usage(
            "--source, --app and --target are alternatives".into(),
        ));
    }
    let partial = args.flag("--partial");
    let language = live::value(args, "--language")?;
    let limit = live::seconds(args)?;
    let backend = live::backend(args)?;
    if !args.positionals()?.is_empty() {
        return Err(Failure::Usage(USAGE.into()));
    }

    let settings = Settings::load();
    let (target, graph) = listen_to(&settings, source_id.as_deref(), app, node)?;
    let wanted = myna_graphs::graphs::model_provider(
        graph.as_ref().and_then(|g| g.model.provider.clone()),
        settings.speech_model.clone(),
    );
    let socket = live::socket(&backend, wanted.as_deref())?;
    let language = language
        .or_else(|| {
            graph
                .as_ref()
                .map(|g| g.language.clone())
                .filter(|l| !l.is_empty())
        })
        .or_else(|| settings.language.clone());
    let config = SessionConfig {
        language,
        engine: graph.as_ref().and_then(|g| g.model.engine.clone()),
        commit: Some(Commit::Early),
        ..Default::default()
    };

    let mut builder = CaptureSource::builder(AudioFormat::default()).role(CaptureRole::Captions);
    if let Some(target) = target {
        builder = builder.capture_target(target);
    }
    let source = builder.backend(Box::new(PipeWireBackend::new())).build();
    let capture = source.stop_handle();
    let (events, heard) = mpsc::channel::<OrchestratorEvent>(64);
    let session = tokio::spawn(async move {
        let backend = WsUnixIe115Backend::new(&socket);
        run_dictation(&backend, config, source, &mut ChannelSink(events)).await
    });
    let said = print_events(
        heard,
        live::stop_signal(limit),
        &capture,
        partial,
        args.json,
    )
    .await?;
    if let Ok(Ok(Err(e))) = tokio::time::timeout(Duration::from_secs(5), session).await {
        return Err(Failure::failed(
            "captions_failed",
            format!("{}: {e}", e.headline()),
        ));
    }
    Ok(Report::new(
        String::new(),
        json!({"command": "captions", "event": "end", "text": said}),
    ))
}
