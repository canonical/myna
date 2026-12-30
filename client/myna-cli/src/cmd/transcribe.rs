//! `myna transcribe`: an audio or video file to text, in this process.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use async_trait::async_trait;
use myna_audio::media::{self, Decoder, MediaError};
use myna_core::{Commit, Segment, SessionConfig, normalize_keywords};
use myna_orchestrator::backend::share::{ProviderDirs, resolve_for};
use myna_orchestrator::{
    OrchestratorEvent, SessionOutcome, TextSink, WsUnixIe115Backend, run_dictation,
};
use myna_providers::{diarization, text};
use serde_json::json;

use super::decoded;
use super::setup::{Setup, catalog, processing};
use crate::cli::{Args, Failure, Outcome, Report};

pub(crate) const USAGE: &str = "\
myna transcribe - transcribe an audio or video file, in this process

USAGE:
    myna transcribe <file> [--setup <id>] [--diarize] [--language <code>]
                    [--provider-dir <dir>]... [--json]

The file is decoded with GStreamer's command-line tools, streamed to the
speech provider found as `myna models` finds it (a socket-activated provider
starts on connect), and the result goes through the steps of the setup
(--setup, else the dictation setup in use). Nothing needs to be running.

--diarize labels who spoke, through the diarization provider; a setup with
speaker labels on does so too, and goes without when none is installed. The
text goes to stdout, progress and notices to stderr.
";

/// What the speech model said: the full text, its word times and the
/// language it heard.
#[derive(Default)]
struct Heard {
    words: Vec<Segment>,
    language: Option<String>,
}

#[async_trait]
impl TextSink for Heard {
    async fn emit(&mut self, event: OrchestratorEvent) {
        if let OrchestratorEvent::Segments(mut words) = event {
            self.words.append(&mut words);
        } else if let OrchestratorEvent::Language(language) = event {
            self.language = Some(language);
        }
    }
}

pub(crate) async fn run(args: &mut Args) -> Outcome {
    let asked = args.values("--setup")?.pop();
    let language = args.values("--language")?.pop();
    let diarize = args.flag("--diarize");
    let dirs = ProviderDirs::discover(
        args.values("--provider-dir")?
            .into_iter()
            .map(Into::into)
            .collect(),
    );
    let [file] = <[String; 1]>::try_from(args.positionals()?).map_err(|wrong| {
        Failure::Usage(format!("expected one file, got {}\n\n{USAGE}", wrong.len()))
    })?;
    let file = PathBuf::from(file);
    let setup = Setup::load(asked.as_deref())?;
    let language = language.or_else(|| setup.language());
    let want_speakers = diarize || setup.graph.speaker_labels;
    let started = Instant::now();

    if !file.is_file() {
        return Err(unreadable(&file, "not a file"));
    }
    let speech = resolve_for(&dirs, setup.speech_provider().as_deref())
        .map_err(|e| Failure::failed("no_provider", format!("{}\n{e}", e.headline())))?;
    let (source, streamed) = decoded::open(&file).await?;
    let config = SessionConfig {
        language: language.clone(),
        keywords: normalize_keywords(&setup.settings.vocabulary),
        timestamp_granularity: want_speakers.then(|| "word".to_owned()),
        engine: setup.graph.model.engine.clone(),
        commit: Some(Commit::End),
        ..Default::default()
    };
    let mut heard = Heard::default();
    let found = catalog(&dirs).await;
    let backend = WsUnixIe115Backend::new(&speech.socket);
    let (outcome, ()) = tokio::join!(
        run_dictation(&backend, config, source, &mut heard),
        text::warm(&setup.graph, language.as_deref(), &found),
    );
    let transcript = match outcome {
        Ok(SessionOutcome::Completed { transcript }) => transcript,
        Ok(SessionOutcome::Failed { code, failure }) => {
            return Err(Failure::failed(
                "transcription_failed",
                format!("{} [{code}]: {}", failure.headline, failure.detail),
            ));
        }
        Ok(SessionOutcome::Aborted) => {
            return Err(Failure::failed(
                "transcription_failed",
                "the session was aborted",
            ));
        }
        Err(e) => return Err(Failure::failed("transcription_failed", e.headline())),
    };
    let spoken = started.elapsed();
    let audio_seconds = streamed.finish();

    let mut speakers = None;
    let mut text_in = transcript.trim().to_owned();
    if want_speakers && !text_in.is_empty() {
        match label(&dirs, &file, &heard.words).await {
            Ok(Some(labelled)) => {
                speakers = Some(labelled.transcript.speakers.len());
                text_in = labelled.text;
            }
            Ok(None) => speakers = Some(0),
            Err(why) if diarize => return Err(Failure::failed("no_diarization", why)),
            Err(why) => eprintln!("myna: speakers not labelled: {why}"),
        }
    }

    let heard_in = heard.language.or(language);
    let done = text::process(&setup.graph, heard_in.as_deref(), &found, &text_in, None).await;
    Ok(Report::new(
        format!("{}\n", done.text),
        json!({
            "file": file,
            "setup": setup.id(asked.as_deref()),
            "language": heard_in,
            "audio_seconds": audio_seconds,
            "elapsed_seconds": started.elapsed().as_secs_f64(),
            "speech_seconds": spoken.as_secs_f64(),
            "speech_provider": speech.id,
            "speakers": speakers,
            "text": done.text,
            "processing": processing(&done),
        }),
    ))
}

/// Speaker labelling takes the whole sound at once, so it decodes the file
/// again: only a `--diarize` run holds the PCM in memory.
async fn label(
    dirs: &ProviderDirs,
    file: &Path,
    words: &[Segment],
) -> Result<Option<diarization::Labelled>, String> {
    if words.is_empty() {
        return Err("the speech model gives no word timings".into());
    }
    let socket = diarization::discover_socket(Some(dirs))
        .ok_or("speaker identification is not installed")?;
    let pcm = decode(file)
        .await
        .map_err(|failure| failure.message().to_owned())?;
    diarization::label(&socket, &pcm, words).await
}

pub(super) fn unreadable(file: &Path, why: &str) -> Failure {
    Failure::failed("unreadable", format!("{}: {why}", file.display()))
}

/// The file's sound as the speech models take it.
async fn decode(file: &Path) -> Result<Vec<u8>, Failure> {
    let uri = media::file_uri(file).map_err(|e| unreadable(file, &e.to_string()))?;
    let read = tokio::task::spawn_blocking(move || {
        let mut decoder = Decoder::open(&uri)?;
        let mut pcm = Vec::new();
        decoder.read_to_end(&mut pcm).map_err(|e| {
            myna_core::info_log!("transcribe", "reading the decoded sound failed: {e}");
            MediaError::Unreadable
        })?;
        Ok::<_, MediaError>(pcm)
    })
    .await
    .map_err(|e| unreadable(file, &e.to_string()))?;
    match read {
        Ok(pcm) if !pcm.is_empty() => Ok(pcm),
        Ok(_) | Err(MediaError::Unreadable) => Err(unreadable(file, "no sound found in it")),
        Err(e @ MediaError::ToolsMissing(_)) => Err(Failure::failed("no_decoder", e.to_string())),
    }
}
