//! Dictation, file-transcription, and live-captions session factories.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc;

use myna_audio::{CaptureSource, PipeWireBackend};
use myna_core::language::ModelFamily;
use myna_core::{AudioFormat, Commit, SessionConfig};
use myna_desktop::captions_audio::Recorded;
use myna_desktop::controller::{ChannelSink, SessionRun};
use myna_desktop::dbus::SharedBus;
use myna_desktop::indicator::readiness::{Readiness, ReadinessTee};
use myna_desktop::process::{pipeline::Pipeline, providers};
use myna_desktop::{Live, Session};
use myna_graphs::graphs::Graph;
use myna_orchestrator::backend::share::{BackendSocket, ProviderDirs, ResolveError};
use myna_orchestrator::{
    BackendError, OrchestratorEvent, StopHandle, WsUnixIe115Backend, run_dictation,
};

use super::Args;
use super::settings::{LiveSettings, backend_streams};

/// The microphone a press records from: the `--target` override, else the
/// one the setup picked. None is the system default.
pub(super) fn press_microphone(over: Option<&str>, graph: Option<&Graph>) -> Option<String> {
    use myna_graphs::graphs::Source;
    over.map(str::to_owned).or_else(|| {
        if let Source::Mic { node } = &graph?.source {
            Some(node.clone())
        } else {
            None
        }
    })
}

/// What a press leaves for the record of past dictations: the microphone's
/// audio and the speech model that heard it.
#[derive(Clone)]
pub(super) struct PressRecord {
    pub(super) tape: myna_desktop::tape::Tape,
    pub(super) served: Live<Option<(String, String)>>,
}

/// Build the per-Press session factory: a fresh backend connection + live
/// capture source, run through the orchestrator (capture-at-press, ready-gated).
///
/// NOTE (T21 follow-up): negotiate `input_format` from server capabilities
/// (capabilities.query) rather than assuming the default; the shipped adapters
/// accept the default 16 kHz s16le mono, so the MVP uses it directly.
type CaptureInput = Result<CaptureSource, myna_desktop::files::PcmPipe>;

fn open_capture(
    files: Option<&Arc<myna_desktop::files::FileJobs>>,
    target: Option<&str>,
    graph: Option<&Graph>,
    want_speakers: bool,
) -> Result<CaptureInput, std::io::Error> {
    let pipe = files.and_then(|files| {
        let fd = files.take_pcm()?;
        let tee = want_speakers.then(|| {
            let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
            files.set_pcm_tee(Arc::clone(&buf));
            buf
        });
        Some(myna_desktop::files::PcmPipe::with_tee(fd, tee))
    });
    match pipe {
        Some(Ok(pipe)) => Ok(Err(pipe)),
        Some(Err(e)) => Err(e),
        None => {
            let mut builder = CaptureSource::builder(AudioFormat::default());
            if let Some(node) = press_microphone(target, graph) {
                builder = builder.target(node);
            }
            Ok(Ok(builder
                .backend(Box::new(PipeWireBackend::new()))
                .build()))
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "moves the per-session handles into the single session future"
)]
fn build_session_run(
    socket: PathBuf,
    config: SessionConfig,
    capture: CaptureInput,
    tape: Option<myna_desktop::tape::Tape>,
    pump: Option<(
        SharedBus,
        tokio::sync::watch::Receiver<myna_audio::AudioStats>,
    )>,
    live: LiveSettings,
    forced_preedit: Option<bool>,
    quiet: myna_desktop::sound::quiet::Quiet,
    events: mpsc::Sender<OrchestratorEvent>,
    readiness: Readiness,
    hurry: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> SessionRun {
    Box::pin(async move {
        let backend = WsUnixIe115Backend::new(&socket);
        let backend = match hurry {
            Some(hurry) => backend.hurried_by(hurry),
            None => backend,
        };
        // Beside the session rather than ahead of it: preedit is read per
        // transcript event, and the answer lands long before the first one.
        tokio::spawn(async move {
            live.backend_learned(forced_preedit, backend_streams(&socket).await);
        });
        if let Some((bus, stats)) = pump {
            tokio::spawn(myna_desktop::dbus::pump::run(bus, stats));
        }
        // Tee the event stream so the indicators can tell loading from
        // listening (R4).
        let mut sink = ReadinessTee::new(ChannelSink(events), readiness);
        match (capture, tape) {
            (Ok(source), Some(tape)) => {
                run_dictation(&backend, config, tape.record(quiet.mute(source)), &mut sink).await
            }
            (Ok(source), None) => {
                run_dictation(&backend, config, quiet.mute(source), &mut sink).await
            }
            (Err(pipe), _) => run_dictation(&backend, config, pipe, &mut sink).await,
        }
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "session factory binds daemon wiring handles once at startup"
)]
pub(super) fn make_session(
    backend_socket: BackendSocket,
    args: &Args,
    live: &LiveSettings,
    readiness: Readiness,
    pump_bus: Option<SharedBus>,
    restart: Arc<tokio::sync::Notify>,
    files: Option<Arc<myna_desktop::files::FileJobs>>,
    record: Option<PressRecord>,
) -> impl FnMut(mpsc::Sender<OrchestratorEvent>) -> Session + Send + 'static + use<> {
    let language = live.language.clone();
    let vocabulary = live.vocabulary.clone();
    let target = args.target.clone();
    let forced_preedit = args.preedit;
    let live = live.clone();
    let quiet = live.quiet.clone();
    move |events: mpsc::Sender<OrchestratorEvent>| {
        let readiness = readiness.clone();
        // Reset readiness synchronously when the session is created so
        // `ready_seen` is false before the controller publishes Recording.
        readiness.reset();
        // Re-resolved per Press so a backend connected, refreshed, or swapped
        // after startup is picked up without a restart.
        let graph = if files.is_some() {
            live.file_graph()
        } else {
            live.press_graph()
        };
        let wanted = live.model_for(graph.as_ref());
        let served = record.as_ref().map(|r| &r.served);
        if let Some(served) = served {
            served.set(None);
        }
        let socket = match backend_socket.resolve_for(wanted.as_deref()) {
            Ok(provider) => {
                if let (Some(served), Some(snap)) = (served, provider.id) {
                    let engine = graph.as_ref().and_then(|g| g.model.engine.clone());
                    served.set(Some((snap, engine.unwrap_or_default())));
                }
                provider.socket
            }
            Err(e) => {
                if e.needs_restart() {
                    restart.notify_one();
                }
                return no_backend(e);
            }
        };
        let want_speakers = files.is_some() && graph.as_ref().is_some_and(|g| g.speaker_labels);
        let capture = match open_capture(
            files.as_ref(),
            target.as_deref(),
            graph.as_ref(),
            want_speakers,
        ) {
            Ok(capture) => capture,
            Err(e) => return failed_file(e),
        };
        let (stop, stats) = match &capture {
            Ok(source) => (source.stop_handle(), Some(source.stats())),
            Err(_) => (StopHandle::default(), None),
        };
        let tape = record.as_ref().map(|r| r.tape.clone()).filter(|tape| {
            tape.clear();
            live.history.get().is_some()
        });
        let config = SessionConfig {
            language: language.get(),
            keywords: vocabulary.get(),
            timestamp_granularity: want_speakers.then(|| "word".to_owned()),
            engine: graph.as_ref().and_then(|g| g.model.engine.clone()),
            // Nobody watches a file's text arrive.
            commit: files.is_some().then_some(Commit::End),
            ..Default::default()
        };
        let pump = pump_bus
            .clone()
            .zip(capture.as_ref().ok())
            .map(|(bus, source)| (bus, source.stats()));
        let run = build_session_run(
            socket,
            config,
            capture,
            tape,
            pump,
            live.clone(),
            forced_preedit,
            quiet.clone(),
            events,
            readiness,
            files.as_ref().map(|files| files.hurry()),
        );
        Session { run, stop, stats }
    }
}

/// The captions graphs' own sessions: a capture of the node a source
/// resolved to, through the same backend socket dictation uses. A backend
/// connected after the daemon started is not picked up here: only a press
/// restarts the daemon, and a restart would end the captions.
pub(super) struct CaptionBackend {
    socket: BackendSocket,
    language: Live<Option<String>>,
    speech_model: Live<Option<String>>,
    /// Where what the captions hear is saved, while it is.
    audio_folder: Live<Option<PathBuf>>,
    /// Where the text providers are, for the steps of a setup.
    text_dir: Option<ProviderDirs>,
    /// The voice a captions setup's Read aloud output speaks with: the one
    /// dictation uses, so what is said never overlaps.
    speaker: Arc<myna_providers::voice::VoiceSpeech>,
}

impl CaptionBackend {
    /// The model a setup runs on: its own, else Myna's, but a setup in a
    /// language `FunASR` does best never lands on another when it is
    /// connected, as Whisper on a CPU falls behind live speech there.
    fn speech_for(&self, graph: &Graph) -> Option<String> {
        let language = Some(graph.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| self.language.get());
        let providers = self.socket.providers();
        let installed: Vec<ModelFamily> = providers
            .iter()
            .filter_map(|p| ModelFamily::from_id(p.id.as_deref()?))
            .collect();
        prefer_funasr(
            graph.model.provider.clone(),
            self.speech_model.get(),
            language.as_deref(),
            &installed,
        )
    }

    /// `source`, also saved while the developer option asks for it.
    fn recorded(&self, source: CaptureSource, graph: &Graph) -> Recorded<CaptureSource> {
        Recorded::new(source, self.audio_folder.clone(), graph.name.clone())
    }
}

impl myna_desktop::captions::CaptionSessions for CaptionBackend {
    fn speaker(&self) -> Option<Arc<dyn myna_platform::speech::Speaker>> {
        let speaker = Arc::clone(&self.speaker);
        Some(speaker)
    }

    fn processor(&self, graph: &Graph) -> Box<dyn myna_desktop::process::pipeline::Processor> {
        let language = Some(graph.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| self.language.get());
        let dir = self.text_dir.clone();
        let pipeline = Pipeline::for_captions(graph.clone(), Live::new(language), move || {
            dir.as_ref().map(providers::sources).unwrap_or_default()
        })
        .packaging(myna_desktop::adapters::current().clone());
        Box::new(pipeline)
    }

    fn start(
        &self,
        graph: &Graph,
        target: myna_audio::Target,
        events: mpsc::Sender<OrchestratorEvent>,
    ) -> Session {
        let wanted = self.speech_for(graph);
        let socket = match self.socket.resolve_for(wanted.as_deref()) {
            Ok(provider) => provider.socket,
            Err(e) => return no_backend(e),
        };
        let backend = WsUnixIe115Backend::new(&socket);
        let source = CaptureSource::builder(AudioFormat::default())
            .capture_target(target)
            .role(myna_audio::CaptureRole::Captions)
            .backend(Box::new(PipeWireBackend::new()))
            .build();
        let stop = source.stop_handle();
        // Whether audio flows, which ends a wait on a quiet source.
        let stats = Some(source.stats());
        let source = self.recorded(source, graph);
        let language = Some(graph.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| self.language.get());
        let config = SessionConfig {
            language,
            timestamp_granularity: graph.speaker_labels.then(|| "word".to_owned()),
            engine: graph.model.engine.clone(),
            commit: Some(Commit::Early),
            ..Default::default()
        };
        let run: SessionRun = Box::pin(async move {
            let mut sink = ChannelSink(events);
            run_dictation(&backend, config, source, &mut sink).await
        });
        Session { run, stop, stats }
    }

    fn start_diarized(
        &self,
        graph: &Graph,
        target: myna_audio::Target,
        events: mpsc::Sender<OrchestratorEvent>,
        turns_tx: mpsc::Sender<Vec<myna_core::diarization::SpeakerTurn>>,
    ) -> Session {
        let diar_sock = graph
            .speaker_labels
            .then(|| myna_providers::diarization::discover_socket(self.text_dir.as_ref()))
            .flatten();
        let Some(diar_sock) = diar_sock else {
            return self.start(graph, target, events);
        };
        let wanted = self.speech_for(graph);
        let socket = match self.socket.resolve_for(wanted.as_deref()) {
            Ok(provider) => provider.socket,
            Err(e) => return no_backend(e),
        };
        let backend = WsUnixIe115Backend::new(&socket);
        let source = CaptureSource::builder(AudioFormat::default())
            .capture_target(target)
            .role(myna_audio::CaptureRole::Captions)
            .backend(Box::new(PipeWireBackend::new()))
            .build();
        let stop = source.stop_handle();
        let stats = Some(source.stats());
        let source = self.recorded(source, graph);
        let language = Some(graph.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| self.language.get());
        let config = SessionConfig {
            language,
            timestamp_granularity: Some("word".to_owned()),
            engine: graph.model.engine.clone(),
            commit: Some(Commit::Early),
            ..Default::default()
        };
        let run: SessionRun = Box::pin(async move {
            let mut sink = ChannelSink(events);
            match myna_providers::diarization::open_live(&diar_sock).await {
                Ok(live) => {
                    let mut rx = live.turns_rx;
                    let pump = tokio::spawn(async move {
                        while let Some(turns) = rx.recv().await {
                            if turns_tx.send(turns).await.is_err() {
                                break;
                            }
                        }
                    });
                    let teed =
                        myna_providers::diarization::TeeAudioSource::new(source, live.audio_tx);
                    let res = run_dictation(&backend, config, teed, &mut sink).await;
                    pump.abort();
                    res
                }
                Err(e) => {
                    myna_core::info_log!("captions", "live diarization unavailable: {e}");
                    run_dictation(&backend, config, source, &mut sink).await
                }
            }
        });
        Session { run, stop, stats }
    }
}

/// Follow the captions graphs that are switched on. Without `PipeWire` there
/// is nothing to listen to: said once, and dictation goes on.
pub(super) fn spawn_captions(
    args: &Args,
    live: &LiveSettings,
    board: myna_desktop::captions::Board,
    speaker: Arc<myna_providers::voice::VoiceSpeech>,
) {
    let Some(socket) = args.backend.clone() else {
        return;
    };
    let nodes = match myna_audio::AudioNodes::new() {
        Ok(nodes) => nodes,
        Err(e) => {
            myna_core::info_log!("captions", "off: cannot list audio nodes ({e})");
            return;
        }
    };
    let text_dir = match &socket {
        BackendSocket::Search(dir) => Some(dir.clone()),
        BackendSocket::Fixed(_) => None,
    };
    let sessions = Arc::new(CaptionBackend {
        socket,
        language: live.language.clone(),
        speech_model: live.speech_model.clone(),
        audio_folder: live.captions_audio.clone(),
        text_dir,
        speaker,
    });
    let wanted = live.captions.subscribe();
    tokio::spawn(async move {
        // Kept for as long as the runner runs: dropping it ends the watch.
        let _nodes_alive = &nodes;
        myna_desktop::captions::serve(
            wanted,
            nodes.watch(),
            sessions,
            board,
            myna_desktop::captions::Timing::default(),
        )
        .await;
    });
}

/// A file whose pipe could not be read: the session fails at once.
pub(super) fn failed_file(e: std::io::Error) -> Session {
    let run: SessionRun = Box::pin(async move { Err(BackendError::Transport(e.to_string())) });
    (run, StopHandle::default()).into()
}

/// The session a Press gets when no backend is connected: it fails
/// immediately, which the controller reports on the indicator exactly like any
/// other backend error. Not exiting matters - "no backend yet" is the normal
/// state between `snap install myna` and the first `snap connect`, and it is a
/// state the user fixes without touching the daemon.
pub(super) fn no_backend(e: ResolveError) -> Session {
    let run: SessionRun = Box::pin(async move { Err(BackendError::Resolve(e)) });
    (run, StopHandle::default()).into()
}

/// [`myna_graphs::graphs::model_provider`], except that a setup naming no
/// model, in a language `FunASR` is the measured best of among `installed`,
/// runs on `FunASR`.
fn prefer_funasr(
    own: Option<String>,
    default: Option<String>,
    language: Option<&str>,
    installed: &[ModelFamily],
) -> Option<String> {
    let funasr = ModelFamily::from_id("myna-funasr")?;
    let best =
        language.and_then(|language| myna_core::language::recommend_among(&[language], installed));
    if own.is_none() && best == Some(funasr) {
        return Some(funasr.provider_id().to_owned());
    }
    myna_graphs::graphs::model_provider(own, default)
}

#[cfg(test)]
mod funasr_tests {
    use super::*;

    fn family(id: &str) -> ModelFamily {
        ModelFamily::from_id(id).unwrap()
    }

    #[test]
    fn chinese_captions_with_no_model_of_their_own_run_on_funasr() {
        let both = [family("myna-whisper"), family("myna-funasr")];
        let funasr = family("myna-funasr").provider_id().to_owned();
        for language in ["zh", "ja", "ko"] {
            assert_eq!(
                prefer_funasr(None, Some("myna-whisper".into()), Some(language), &both),
                Some(funasr.clone()),
                "{language}"
            );
        }
    }

    #[test]
    fn a_named_model_other_languages_and_a_missing_funasr_change_nothing() {
        let both = [family("myna-whisper"), family("myna-funasr")];
        let whisper = Some("myna-whisper".to_owned());
        assert_eq!(
            prefer_funasr(whisper.clone(), None, Some("zh"), &both),
            whisper
        );
        assert_eq!(
            prefer_funasr(None, whisper.clone(), Some("en"), &both),
            whisper
        );
        assert_eq!(
            prefer_funasr(None, whisper.clone(), Some("zh"), &[family("myna-whisper")]),
            whisper
        );
        assert_eq!(prefer_funasr(None, whisper.clone(), None, &both), whisper);
    }
}
