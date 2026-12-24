//! Transcribing a file: Myna Settings, which is not confined, decodes it and
//! hands the daemon 16 kHz mono S16LE PCM on a pipe (`TranscribeFile`). The
//! daemon never opens the file, so its confinement does not grow. The job
//! runs as one dictation with the pipe as its source and the chosen setup's
//! steps; its outputs are the setup's clipboard and File outputs, else the
//! file's own text.

use std::os::fd::OwnedFd;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures_util::{FutureExt, StreamExt};
use gettextrs::gettext;
use myna_core::activity::Kind;
use myna_core::diarization::SpeakerTranscript;
use myna_core::{AudioFormat, CaptureHealth, CaptureHealthStream, PcmChunk, Segment};
use myna_graphs::graphs::{Graph, Output, Sink};
use myna_orchestrator::backend::share::{ProviderDirs, ResolveError};
use myna_orchestrator::{AudioSource, CaptureError, CaptureStream};
use myna_orchestrator::{BackendError, OrchestratorEvent, SessionOutcome};
use myna_settings::history::Outcome as Ending;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::activity::Tracker;
use crate::controller::{Session, SessionFactory};
use crate::pipeline::Processor;

/// One file to transcribe.
#[derive(Debug)]
pub struct FileJob {
    /// The setup whose model and steps run it, of any kind.
    pub setup: String,
    /// The granted path of the text file the transcript is saved to.
    pub name: String,
    pub pcm: OwnedFd,
}

/// How a job ended, published as the `FileResult` property. `ok` is that
/// the transcript reached at least one output; `saved` names the files in
/// the output folder it was written to, `copied` whether it is on the
/// clipboard, and `message` the first output that failed or what went
/// wrong.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FileResult {
    pub name: String,
    pub ok: bool,
    pub message: String,
    pub saved: Vec<String>,
    pub copied: bool,
    /// Present when speaker labels were enabled and at least two distinct
    /// speakers were found; Settings uses this to render the instant rename UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speakers: Option<SpeakerTranscript>,
}

#[derive(Debug, Default)]
struct Jobs {
    /// Submitted, not yet started by a press.
    queued: Option<FileJob>,
    /// Running: its setup and text file.
    running: Option<(String, String)>,
    /// The pipe of the running job, until its session takes it.
    pcm: Option<OwnedFd>,
    /// Optional PCM tee buffer when speaker labels are enabled for the job.
    pcm_tee: Option<Arc<Mutex<Vec<u8>>>>,
    /// Structured speaker transcript produced by offline diarization, attached
    /// to `FileResult` when `finish` publishes it.
    speakers: Option<SpeakerTranscript>,
    /// Provider search dir for discovering `ROLE=diarization`.
    backend_dir: Option<ProviderDirs>,
    /// Why a job with speaker labels on came out without them.
    unlabelled: Option<String>,
    /// The stopped job ended without the backend's answer: what it had not
    /// said yet is not in the result.
    gave_up: bool,
}

/// How long a stopped job waits in silence for the backend to finish what it
/// holds before it keeps the text already heard and ends. Whisper takes up to
/// one decode to read the stop and another to decode its held window, 6.5 s
/// and 9 s on a CI runner, with nothing heard from it in between: a grace of
/// 15 s from the click ended that job with no text.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(45);

/// The one file job, from `TranscribeFile` to its result.
#[derive(Debug, Default)]
pub struct FileJobs {
    jobs: Mutex<Jobs>,
    announce: Mutex<Option<mpsc::UnboundedSender<FileResult>>>,
    queued: tokio::sync::Notify,
    stop: tokio::sync::Notify,
    hurry: Arc<AtomicBool>,
}

impl FileJobs {
    /// Results are published on `tx` once the bus serves them.
    pub fn announce_on(&self, tx: mpsc::UnboundedSender<FileResult>) {
        *self
            .announce
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tx);
    }

    /// Queue `job`. False while another is queued or running.
    pub fn submit(&self, job: FileJob) -> bool {
        let mut jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if jobs.queued.is_some() || jobs.running.is_some() {
            return false;
        }
        jobs.queued = Some(job);
        self.queued.notify_one();
        true
    }

    /// Set once the running job was stopped: the backend is to recognise
    /// what it already holds and drop the audio queued behind it. Read when
    /// the end of the audio goes out, so the stop must come first.
    pub fn hurry(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.hurry)
    }

    /// Stop the running job: the backend finishes what it already holds
    /// and drops the audio queued behind it, so the text heard so far
    /// follows within seconds. False when no job runs.
    pub fn stop(&self) -> bool {
        let running = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running
            .is_some();
        if running {
            self.hurry.store(true, Ordering::SeqCst);
            self.stop.notify_one();
        }
        running
    }

    /// Resolves when a job has been queued since the last wait.
    pub async fn submitted(&self) {
        self.queued.notified().await;
    }

    /// Take a queued job as its run begins.
    pub fn begin(&self) -> bool {
        let mut jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(job) = jobs.queued.take() else {
            return false;
        };
        jobs.running = Some((job.setup, job.name));
        jobs.pcm = Some(job.pcm);
        jobs.gave_up = false;
        // A stop that arrived after the last job ended is not this one's.
        let _ = self.stop.notified().now_or_never();
        self.hurry.store(false, Ordering::SeqCst);
        true
    }

    /// The setup the queued or running job names.
    pub fn setup(&self) -> Option<String> {
        let jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        jobs.queued
            .as_ref()
            .map(|job| job.setup.clone())
            .or_else(|| jobs.running.as_ref().map(|(setup, _)| setup.clone()))
    }

    /// The text file of the running job.
    pub fn running(&self) -> Option<String> {
        let jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        jobs.running.as_ref().map(|(_, name)| name.clone())
    }

    /// The running job's pipe, once.
    pub fn take_pcm(&self) -> Option<OwnedFd> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pcm
            .take()
    }

    /// Remember the backend search directory for diarization provider discovery.
    pub fn set_backend_dir(&self, dir: Option<ProviderDirs>) {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .backend_dir = dir;
    }

    /// Attach a PCM tee buffer for the running job when speaker labels are on.
    pub fn set_pcm_tee(&self, tee: Arc<Mutex<Vec<u8>>>) {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pcm_tee = Some(tee);
    }

    fn take_pcm_tee(&self) -> Option<Arc<Mutex<Vec<u8>>>> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pcm_tee
            .take()
    }

    fn backend_dir(&self) -> Option<ProviderDirs> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .backend_dir
            .clone()
    }

    fn set_speakers(&self, speakers: Option<SpeakerTranscript>) {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .speakers = speakers;
    }

    pub(crate) fn set_gave_up(&self) {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gave_up = true;
    }

    /// Whether the running job ended on the grace after Stop, the backend
    /// still busy, and not on its own end. Cleared when the next job begins.
    pub(crate) fn took_the_grace(&self) -> bool {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gave_up
    }

    fn set_unlabelled(&self, why: String) {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unlabelled = Some(why);
    }

    /// The running job is over: publish how it went. `result.name` is
    /// the job's own. A result with nothing to say carries why speakers
    /// were not labelled, if they were not.
    pub fn finish(&self, mut result: FileResult) {
        let (name, speakers, unlabelled) = {
            let mut jobs = self
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            jobs.pcm = None;
            jobs.pcm_tee = None;
            let speakers = jobs.speakers.take();
            let unlabelled = jobs.unlabelled.take();
            (
                jobs.running.take().map(|(_, name)| name),
                speakers,
                unlabelled,
            )
        };
        let Some(name) = name else { return };
        if result.speakers.is_none() {
            result.speakers = speakers;
        }
        if let Some(why) = unlabelled.filter(|_| result.message.is_empty()) {
            result.message = why;
        }
        let announce = self
            .announce
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tx) = announce.as_ref() {
            if tx.send(FileResult { name, ..result }).is_err() {
                myna_core::dbg_log!("files", "file result listener dropped");
            }
        }
    }
}

/// Resolves when the stop grace is over; never while no stop was seen.
async fn grace_over(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => {
            myna_orchestrator::clock::sleep(
                at.saturating_duration_since(tokio::time::Instant::now()),
            )
            .await;
        }
        None => std::future::pending().await,
    }
}

/// Run the jobs `files` queues, one after another, for as long as the
/// daemon lives. A file is no dictation: nothing here touches the indicator,
/// the cues or a text field; Settings' own window shows the job.
pub async fn serve(
    files: Arc<FileJobs>,
    mut session: impl SessionFactory,
    mut processor: impl Processor,
    activity: Option<Arc<Tracker>>,
) {
    loop {
        run_queued(&files, &mut session, &mut processor, activity.as_deref()).await;
        files.submitted().await;
    }
}

/// What the backend said, joined as its pieces say.
#[derive(Default)]
struct Told {
    text: String,
    joiner: myna_core::join::Joiner,
}

/// Take what the backend said into the job's text, word times and failure.
fn heard_from_backend(
    event: OrchestratorEvent,
    processor: &mut dyn Processor,
    told: &mut Told,
    words: &mut Vec<Segment>,
    failure: &mut Option<String>,
) {
    match event {
        OrchestratorEvent::Final(piece) => told.joiner.append(&mut told.text, &piece),
        OrchestratorEvent::Segments(segs) => words.extend(segs),
        OrchestratorEvent::Language(language) => processor.heard_language(&language),
        OrchestratorEvent::Error { failure: f, .. } => {
            failure.get_or_insert(f.headline);
        }
        OrchestratorEvent::Loading
        | OrchestratorEvent::Ready
        | OrchestratorEvent::Transcribing
        | OrchestratorEvent::Snippet(_)
        | OrchestratorEvent::Unstable(_)
        | OrchestratorEvent::Done(_)
        | OrchestratorEvent::AudioDropped
        | OrchestratorEvent::CaptureLost { .. }
        | OrchestratorEvent::Warning { .. } => {}
    }
}

/// Run the queued job, if there is one, to its result.
pub async fn run_queued(
    files: &FileJobs,
    session: &mut dyn SessionFactory,
    processor: &mut dyn Processor,
    activity: Option<&Tracker>,
) {
    if files.setup().is_none() {
        return;
    }
    // Takes the job from the queue.
    processor.prepare();
    if files.running().is_none() {
        return;
    }
    // A file that cannot be saved is told now, not after the transcription.
    if let Some(message) = processor.unreachable() {
        files.finish(FileResult {
            message,
            ..FileResult::default()
        });
        return;
    }
    if let Some(activity) = activity {
        activity.base(Some(Kind::Transcribing));
    }
    let (events, mut heard) = mpsc::channel::<OrchestratorEvent>(64);
    let Session { run, .. } = session.start(events);
    let cancel = processor.cancel();
    let mut told = Told::default();
    let mut words: Vec<Segment> = Vec::new();
    let mut failure: Option<String> = None;
    let mut cancelled = false;
    let mut done = None;
    let mut open = true;
    {
        tokio::pin!(run);
        let mut absorb = |event: OrchestratorEvent, processor: &mut dyn Processor| {
            heard_from_backend(event, processor, &mut told, &mut words, &mut failure);
        };
        let mut give_up: Option<tokio::time::Instant> = None;
        while open || done.is_none() {
            tokio::select! {
                event = heard.recv(), if open => match event {
                    Some(event) => {
                        absorb(event, processor);
                        if give_up.is_some() {
                            give_up = Some(tokio::time::Instant::now() + STOP_GRACE);
                        }
                    }
                    None => open = false,
                },
                result = &mut run, if done.is_none() => done = Some(result),
                () = async {
                    match &cancel {
                        Some(cancel) => cancel.wait().await,
                        None => std::future::pending().await,
                    }
                }, if !cancelled => {
                    cancelled = true;
                    break;
                }
                () = files.stop.notified(), if give_up.is_none() => {
                    give_up = Some(tokio::time::Instant::now() + STOP_GRACE);
                }
                () = grace_over(give_up) => {
                    while let Ok(event) = heard.try_recv() {
                        absorb(event, processor);
                    }
                    files.set_gave_up();
                    break;
                }
            }
        }
    }
    if let Some(activity) = activity {
        activity.base(None);
    }
    if cancelled {
        processor.finished(Ending::Cancelled, "").await;
        return;
    }
    let failure = failure.or_else(|| match done {
        Some(Err(e)) => Some(failed(&e)),
        Some(Ok(SessionOutcome::Failed { failure, .. })) => Some(failure.headline),
        _ => None,
    });
    if let Some(message) = failure {
        files.finish(FileResult {
            message,
            ..FileResult::default()
        });
        return;
    }
    label_speakers(files, &words, &mut told.text, activity).await;
    if processor.holds() {
        processor.process(told.text.trim().to_owned()).await;
    } else {
        processor.passed(&told.text);
    }
    processor.finished(Ending::Typed, "").await;
}

async fn label_speakers(
    files: &FileJobs,
    words: &[Segment],
    text: &mut String,
    activity: Option<&Tracker>,
) {
    let Some(tee) = files.take_pcm_tee() else {
        return;
    };
    let pcm = std::mem::take(
        &mut *tee
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let dir = files.backend_dir();
    let said = !text.trim().is_empty() && !pcm.is_empty();
    let sock = said
        .then(|| crate::diarization::discover_socket(dir.as_ref()))
        .flatten();
    if !said {
        // No speech: nobody to label, and "No speech found" says so.
    } else if words.is_empty() {
        myna_core::info_log!(
            "files",
            "speakers not labelled: no word times from the model"
        );
        files.set_unlabelled(gettext(
            "Speakers were not labelled: the speech model gives no word timings",
        ));
    } else if let Some(sock) = sock {
        if let Some(activity) = activity {
            activity.begin(Kind::Step, &gettext("Identifying speakers"));
        }
        match crate::diarization::label(&sock, &pcm, words).await {
            Ok(Some(labelled)) => {
                *text = labelled.text;
                if labelled.transcript.speakers.len() >= 2 {
                    files.set_speakers(Some(labelled.transcript));
                }
            }
            Ok(None) => {}
            Err(e) => {
                myna_core::info_log!("files", "offline diarization failed: {e}");
                files.set_unlabelled(gettext(
                    "Speakers were not labelled: speaker identification failed",
                ));
            }
        }
        if let Some(activity) = activity {
            activity.end(crate::activity::Ending::Done);
        }
    } else {
        myna_core::info_log!("files", "speakers not labelled: no diarization provider");
        files.set_unlabelled(gettext(
            "Speakers were not labelled: speaker identification is not installed",
        ));
    }
    drop(pcm);
}

/// What a session that never ran says to the person who gave the file.
fn failed(e: &BackendError) -> String {
    if let BackendError::Resolve(ResolveError::Absent(model)) = e {
        gettext("This setup needs {model}, which is not connected.").replace("{model}", model)
    } else {
        e.to_string()
    }
}

/// `graph` for a file: the outputs of the setup that a whole transcript can
/// go to, the clipboard and files, as listed. Typing, captions and reading
/// aloud are for what is said live. A setup with none of them saves to `name`,
/// the text file named after the recording.
pub fn for_file(mut graph: Graph, name: &str) -> Graph {
    graph
        .outputs
        .retain(|o| matches!(o.sink, Sink::File { .. } | Sink::Clipboard));
    if graph.outputs.is_empty() {
        graph.outputs.push(own(name));
    }
    graph
}

/// The text file Settings made and granted for the recording, as an output.
pub fn own(grant: &str) -> Output {
    Output {
        sink: Sink::File {
            path: grant.into(),
            grant: Some(grant.into()),
        },
        steps: Vec::new(),
    }
}

/// PCM from a socket pair or pipe: 16 kHz mono S16LE, as fast as the session takes it.
/// The end of the pipe is the end of the audio.
#[derive(Debug)]
pub struct PcmPipe {
    pipe: UnixStream,
    tee: Option<Arc<Mutex<Vec<u8>>>>,
}

impl PcmPipe {
    /// `fd` must be a socket or pipe end that Settings writes to.
    pub fn new(fd: OwnedFd) -> std::io::Result<Self> {
        Self::with_tee(fd, None)
    }

    /// Like [`PcmPipe::new`], also copying PCM bytes into `tee` so offline
    /// diarization receives the exact same audio as the speech model.
    pub fn with_tee(fd: OwnedFd, tee: Option<Arc<Mutex<Vec<u8>>>>) -> std::io::Result<Self> {
        let stream = std::os::unix::net::UnixStream::from(fd);
        stream.set_nonblocking(true)?;
        Ok(Self {
            pipe: UnixStream::from_std(stream)?,
            tee,
        })
    }
}

/// Reads about 0.1 s at a time.
const CHUNK: usize = 3200;

impl AudioSource for PcmPipe {
    fn format(&self) -> AudioFormat {
        AudioFormat::default()
    }

    fn health(&self) -> CaptureHealthStream {
        futures_util::stream::iter([CaptureHealth::Capturing]).boxed()
    }

    fn capture(self: Box<Self>) -> CaptureStream {
        let format = self.format();
        let tee = self.tee;
        futures_util::stream::unfold(Some(self.pipe), move |pipe| {
            let tee = tee.clone();
            async move {
                let mut pipe = pipe?;
                let mut buf = vec![0u8; CHUNK];
                let mut filled = 0;
                // A whole number of samples, unless the pipe ends.
                while let Some(dst) = buf.get_mut(filled..) {
                    if dst.is_empty() {
                        break;
                    }
                    match pipe.read(dst).await {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(e) => {
                            return Some((Err(CaptureError::Backend(e.to_string())), None));
                        }
                    }
                }
                let filled = filled - filled % usize::from(format.sample_width_bytes);
                if filled == 0 {
                    return None;
                }
                buf.truncate(filled);
                if let Some(tee) = tee {
                    tee.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .extend_from_slice(&buf);
                }
                let next = (filled == CHUNK).then_some(pipe);
                Some((Ok(PcmChunk::new(Bytes::from(buf), format)), next))
            }
        })
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::graphs::Graph;

    fn job(setup: &str, name: &str) -> (FileJob, OwnedFd) {
        let (read, write) = rustix_pipe();
        (
            FileJob {
                setup: setup.into(),
                name: name.into(),
                pcm: read,
            },
            write,
        )
    }

    fn rustix_pipe() -> (OwnedFd, OwnedFd) {
        let (read, write) = std::os::unix::net::UnixStream::pair().unwrap();
        (read.into(), write.into())
    }

    /// A processor that saves nothing, but begins and ends the job as the
    /// pipeline does.
    struct Taker {
        files: Arc<FileJobs>,
        passed: String,
    }

    #[async_trait::async_trait]
    impl Processor for Taker {
        fn prepare(&mut self) {
            self.files.begin();
        }
        fn unreachable(&self) -> Option<String> {
            self.passed.starts_with("unreachable").then(|| {
                "Not saved: talk.txt was moved or deleted. Choose a file again in this setup".into()
            })
        }
        async fn process(&mut self, text: String) -> String {
            text
        }
        fn passed(&mut self, text: &str) {
            self.passed.push_str(text);
        }
        async fn finished(&mut self, _ending: Ending, _unprocessed: &str) {
            self.files.finish(FileResult {
                ok: true,
                ..FileResult::default()
            });
        }
    }

    fn run_with(
        session: impl FnMut(mpsc::Sender<OrchestratorEvent>) -> Session + Send,
    ) -> (FileResult, String) {
        run_taking(session, String::new())
    }

    fn run_taking(
        session: impl FnMut(mpsc::Sender<OrchestratorEvent>) -> Session + Send,
        passed: String,
    ) -> (FileResult, String) {
        let files = Arc::new(FileJobs::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        files.announce_on(tx);
        let (queued, _write) = job("files", "talk.txt");
        assert!(files.submit(queued));
        let mut taker = Taker {
            files: Arc::clone(&files),
            passed,
        };
        let mut session = session;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    run_queued(&files, &mut session, &mut taker, None),
                )
                .await
                .expect("the job ends");
            });
        (rx.try_recv().expect("a result"), taker.passed)
    }

    /// A file whose text has nowhere to go fails before a session starts, not
    /// minutes later after transcribing the whole recording.
    #[test]
    fn a_job_that_cannot_save_fails_before_it_transcribes() {
        let (result, _) = run_taking(
            |_| panic!("no session for a job that cannot save"),
            "unreachable".into(),
        );
        assert!(!result.ok);
        assert_eq!(
            result.message,
            "Not saved: talk.txt was moved or deleted. Choose a file again in this setup"
        );
    }

    #[test]
    fn a_file_job_runs_on_its_own_session_and_ends_with_its_text() {
        let (result, text) = run_with(|events| {
            let run: crate::controller::SessionRun = Box::pin(async move {
                events
                    .send(OrchestratorEvent::Final("Hello there.".into()))
                    .await
                    .unwrap();
                Ok(SessionOutcome::Completed {
                    transcript: "Hello there.".into(),
                })
            });
            (run, myna_core::StopHandle::default()).into()
        });
        assert_eq!((result.name.as_str(), result.ok), ("talk.txt", true));
        assert_eq!(text, "Hello there.");
    }

    /// A stopped job whose backend never answers ends after the grace with
    /// what it already said.
    #[test]
    fn a_stopped_file_whose_backend_never_answers_keeps_what_was_heard() {
        let files = Arc::new(FileJobs::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        files.announce_on(tx);
        let (queued, _write) = job("files", "talk.txt");
        assert!(files.submit(queued));
        let mut taker = Taker {
            files: Arc::clone(&files),
            passed: String::new(),
        };
        let mut session = |events: mpsc::Sender<OrchestratorEvent>| {
            let run: crate::controller::SessionRun = Box::pin(async move {
                events
                    .send(OrchestratorEvent::Final("The first part.".into()))
                    .await
                    .unwrap();
                std::future::pending().await
            });
            Session::from((run, myna_core::StopHandle::default()))
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let stopper = async {
                    while !files.stop() {
                        tokio::task::yield_now().await;
                    }
                };
                tokio::time::timeout(std::time::Duration::from_secs(60), async {
                    tokio::join!(run_queued(&files, &mut session, &mut taker, None), stopper)
                })
                .await
                .expect("a stopped job ends without the rest of the audio");
            });
        let result = rx.try_recv().expect("a result");
        assert!(result.ok);
        assert_eq!(taker.passed, "The first part.");
    }

    /// A stopped job that ends on the grace with nothing heard says so, so
    /// the result is not read as a recording without speech.
    #[test]
    fn a_stopped_file_that_gives_up_with_nothing_heard_is_marked() {
        let files = Arc::new(FileJobs::default());
        let (queued, _write) = job("files", "talk.txt");
        assert!(files.submit(queued));
        let mut taker = Taker {
            files: Arc::clone(&files),
            passed: String::new(),
        };
        let mut session = |_events: mpsc::Sender<OrchestratorEvent>| {
            let run: crate::controller::SessionRun =
                Box::pin(async move { std::future::pending().await });
            Session::from((run, myna_core::StopHandle::default()))
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let stopper = async {
                    while !files.stop() {
                        tokio::task::yield_now().await;
                    }
                };
                tokio::time::timeout(std::time::Duration::from_secs(60), async {
                    tokio::join!(run_queued(&files, &mut session, &mut taker, None), stopper)
                })
                .await
                .expect("a stopped job ends without the backend");
            });
        assert_eq!(taker.passed, "");
        assert!(files.took_the_grace());
    }

    /// Whisper reads a stop after the decode it is in and then decodes its
    /// held window, saying nothing in between: 15.5 s on a CI runner, which
    /// the grace of 15 s from the click ended with no text.
    #[test]
    fn a_stopped_file_waits_for_a_backend_busy_for_longer_than_it_was_first_given() {
        let files = Arc::new(FileJobs::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        files.announce_on(tx);
        let (queued, _write) = job("files", "talk.txt");
        assert!(files.submit(queued));
        let mut taker = Taker {
            files: Arc::clone(&files),
            passed: String::new(),
        };
        let hurry = files.hurry();
        let mut session = |events: mpsc::Sender<OrchestratorEvent>| {
            let hurry = Arc::clone(&hurry);
            let run: crate::controller::SessionRun = Box::pin(async move {
                while !hurry.load(Ordering::SeqCst) {
                    tokio::task::yield_now().await;
                }
                tokio::time::sleep(std::time::Duration::from_secs(25)).await;
                events
                    .send(OrchestratorEvent::Final("The held words.".into()))
                    .await
                    .unwrap();
                Ok(SessionOutcome::Completed {
                    transcript: String::new(),
                })
            });
            Session::from((run, myna_core::StopHandle::default()))
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let stopper = async {
                    while !files.stop() {
                        tokio::task::yield_now().await;
                    }
                };
                tokio::join!(run_queued(&files, &mut session, &mut taker, None), stopper);
            });
        assert!(rx.try_recv().expect("a result").ok);
        assert_eq!(taker.passed, "The held words.");
    }

    /// A stop raises the hurry flag the backend reads when the end of the
    /// audio goes out, and the text the backend then finishes with is kept
    /// along with what was heard before.
    #[test]
    fn a_stopped_file_hurries_the_backend_and_keeps_all_it_says() {
        let files = Arc::new(FileJobs::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        files.announce_on(tx);
        let (queued, _write) = job("files", "talk.txt");
        assert!(files.submit(queued));
        let mut taker = Taker {
            files: Arc::clone(&files),
            passed: String::new(),
        };
        let hurry = files.hurry();
        let mut session = |events: mpsc::Sender<OrchestratorEvent>| {
            let hurry = Arc::clone(&hurry);
            let run: crate::controller::SessionRun = Box::pin(async move {
                events
                    .send(OrchestratorEvent::Final("The first part.".into()))
                    .await
                    .unwrap();
                while !hurry.load(Ordering::SeqCst) {
                    tokio::task::yield_now().await;
                }
                events
                    .send(OrchestratorEvent::Final("The last words.".into()))
                    .await
                    .unwrap();
                Ok(SessionOutcome::Completed {
                    transcript: String::new(),
                })
            });
            Session::from((run, myna_core::StopHandle::default()))
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let stopper = async {
                    while !files.stop() {
                        tokio::task::yield_now().await;
                    }
                };
                let started = tokio::time::Instant::now();
                tokio::join!(run_queued(&files, &mut session, &mut taker, None), stopper);
                assert!(
                    started.elapsed() < STOP_GRACE,
                    "it did not wait out the grace"
                );
            });
        assert!(rx.try_recv().expect("a result").ok);
        assert_eq!(taker.passed, "The first part. The last words.");
    }

    #[test]
    fn a_file_on_a_model_that_is_not_connected_fails_at_once_naming_it() {
        let (result, text) = run_with(|_| {
            let run: crate::controller::SessionRun = Box::pin(async {
                Err(BackendError::Resolve(ResolveError::Absent(
                    "myna-whisper".into(),
                )))
            });
            (run, myna_core::StopHandle::default()).into()
        });
        assert!(!result.ok);
        assert!(
            result.message.contains("myna-whisper"),
            "{}",
            result.message
        );
        assert_eq!(text, "");
    }

    #[test]
    fn a_backend_error_event_ends_the_file_with_that_error() {
        let (result, _) = run_with(|events| {
            let run: crate::controller::SessionRun = Box::pin(async move {
                events
                    .send(OrchestratorEvent::Error {
                        code: "x".into(),
                        failure: myna_orchestrator::Failure::new("Model crashed", "detail"),
                    })
                    .await
                    .unwrap();
                Ok(SessionOutcome::Aborted)
            });
            (run, myna_core::StopHandle::default()).into()
        });
        assert!(!result.ok);
        assert_eq!(result.message, "Model crashed");
    }

    #[test]
    fn one_job_at_a_time_and_its_result_is_announced_once() {
        let jobs = FileJobs::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        jobs.announce_on(tx);
        let (a, _wa) = job("s", "a.txt");
        let (b, _wb) = job("s", "b.txt");
        assert!(jobs.submit(a));
        assert!(!jobs.submit(b), "queued");
        assert_eq!(jobs.setup().as_deref(), Some("s"));
        assert!(jobs.begin());
        assert!(!jobs.begin());
        assert_eq!(jobs.running().as_deref(), Some("a.txt"));
        let (c, _wc) = job("s", "c.txt");
        assert!(!jobs.submit(c), "running");
        assert!(jobs.take_pcm().is_some());
        assert!(jobs.take_pcm().is_none());
        jobs.finish(FileResult {
            ok: true,
            ..FileResult::default()
        });
        jobs.finish(FileResult {
            message: "again".into(),
            ..FileResult::default()
        });
        let result = rx.try_recv().unwrap();
        assert_eq!(result.name, "a.txt");
        assert!(result.ok);
        assert!(rx.try_recv().is_err());
        assert_eq!(jobs.setup(), None);
        let (d, _wd) = job("s", "d.txt");
        assert!(jobs.submit(d), "free again");
    }

    fn outputs(sinks: Vec<Sink>) -> Graph {
        let mut graph = Graph::new("g", "G", Vec::new());
        graph.outputs = sinks
            .into_iter()
            .map(|sink| Output {
                sink,
                steps: Vec::new(),
            })
            .collect();
        graph
    }

    fn sinks(graph: Graph) -> Vec<Sink> {
        graph.outputs.into_iter().map(|o| o.sink).collect()
    }

    fn file(name: &str) -> Sink {
        Sink::File {
            path: name.into(),
            grant: None,
        }
    }

    #[test]
    fn a_file_goes_to_the_clipboard_and_files_its_setup_lists_and_nowhere_else() {
        let graph = outputs(vec![
            Sink::Type,
            Sink::Speak,
            Sink::Clipboard,
            file("log.txt"),
            Sink::Captions,
            file("talk.txt"),
        ]);
        assert_eq!(
            sinks(for_file(graph, "talk.txt")),
            [Sink::Clipboard, file("log.txt"), file("talk.txt")]
        );
    }

    #[test]
    fn the_clipboard_alone_writes_no_text_file() {
        let graph = outputs(vec![Sink::Clipboard]);
        assert_eq!(sinks(for_file(graph, "talk.txt")), [Sink::Clipboard]);
    }

    #[test]
    fn a_setup_with_no_output_a_file_can_use_saves_its_own_text() {
        for listed in [vec![Sink::Type], vec![Sink::Speak, Sink::Type], vec![]] {
            assert_eq!(
                sinks(for_file(outputs(listed), "/run/user/1/doc/a/talk.txt")),
                [own("/run/user/1/doc/a/talk.txt").sink]
            );
        }
    }

    #[tokio::test]
    async fn the_pipe_streams_whole_samples_until_it_closes() {
        use std::io::Write;
        let (read, write) = rustix_pipe();
        let mut write = std::fs::File::from(write);
        let source = Box::new(PcmPipe::new(read).unwrap());
        let mut stream = source.capture();
        let sent = vec![7u8; CHUNK + 101];
        std::thread::spawn(move || {
            write.write_all(&sent).unwrap();
        });
        let mut got = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.unwrap();
            assert_eq!(chunk.data.len() % 2, 0);
            got += chunk.data.len();
        }
        assert_eq!(got, CHUNK + 100, "an odd trailing byte is not a sample");
    }

    fn spawn_mock_diarizer(
        sock: &std::path::Path,
        turns: Vec<myna_core::diarization::SpeakerTurn>,
    ) -> tokio::task::JoinHandle<()> {
        use futures_util::SinkExt;
        use myna_core::diarization::{
            ClientMessage, DIARIZATION_PROTOCOL, DiarizationMode, ServerMessage,
        };
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::UnixListener::bind(sock).unwrap();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(txt) = msg {
                    if let Ok(parsed) = serde_json::from_str::<ClientMessage>(&txt) {
                        match parsed {
                            ClientMessage::SessionStart { mode, .. } => {
                                let ready = ServerMessage::SessionReady {
                                    protocol: DIARIZATION_PROTOCOL.to_owned(),
                                    mode,
                                };
                                drop(
                                    ws.send(Message::text(serde_json::to_string(&ready).unwrap()))
                                        .await,
                                );
                            }
                            ClientMessage::AudioCommit => {
                                let done = ServerMessage::Done {
                                    turns: turns.clone(),
                                };
                                drop(
                                    ws.send(Message::text(serde_json::to_string(&done).unwrap()))
                                        .await,
                                );
                                break;
                            }
                            ClientMessage::Capabilities => {
                                let cap = ServerMessage::Capabilities {
                                    protocol: DIARIZATION_PROTOCOL.to_owned(),
                                    model: "mock".to_owned(),
                                    modes: vec![DiarizationMode::Offline],
                                    sample_rate_hz: 16_000,
                                    max_speakers: 8,
                                };
                                drop(
                                    ws.send(Message::text(serde_json::to_string(&cap).unwrap()))
                                        .await,
                                );
                            }
                        }
                    }
                }
            }
        })
    }

    fn two_sentence_diarized_session(events: mpsc::Sender<OrchestratorEvent>) -> Session {
        let run: crate::controller::SessionRun = Box::pin(async move {
            let word = |start, end, text: &str| Segment {
                start,
                end,
                text: text.into(),
                score: None,
            };
            events
                .send(OrchestratorEvent::Segments(vec![
                    word(0.1, 0.4, "Hello"),
                    word(0.45, 0.8, "there."),
                    word(1.1, 1.4, "Hi"),
                    word(1.45, 1.8, "back."),
                ]))
                .await
                .unwrap();
            events
                .send(OrchestratorEvent::Final("Hello there. Hi back.".into()))
                .await
                .unwrap();
            Ok(SessionOutcome::Completed {
                transcript: "Hello there. Hi back.".into(),
            })
        });
        (run, myna_core::StopHandle::default()).into()
    }

    #[tokio::test]
    async fn two_voice_file_transcribes_with_speaker_labels_and_one_voice_omits_them() {
        use myna_core::diarization::SpeakerTurn;

        let dir = std::env::temp_dir().join(format!("myna-files-diar-{}", std::process::id()));
        let provider_dir = dir.join("myna-diarization");
        std::fs::create_dir_all(&provider_dir).unwrap();
        let sock = provider_dir.join("diarization.sock");
        drop(std::fs::remove_file(&sock));
        std::fs::write(
            provider_dir.join("provider.env"),
            "PROVIDER_ID=d\nROLE=diarization\nUNIX_SOCKET=diarization.sock\n",
        )
        .unwrap();

        // Case 1: two speakers.
        let srv = spawn_mock_diarizer(
            &sock,
            vec![
                SpeakerTurn {
                    start: 0.0,
                    end: 1.0,
                    speaker: 3,
                },
                SpeakerTurn {
                    start: 1.0,
                    end: 2.0,
                    speaker: 1,
                },
            ],
        );

        let files = Arc::new(FileJobs::default());
        files.set_backend_dir(Some(dir.clone().into()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        files.announce_on(tx);
        let (queued, _write) = job("files", "interview.txt");
        assert!(files.submit(queued));
        files.set_pcm_tee(Arc::new(Mutex::new(vec![0u8; 3200])));

        let mut taker = Taker {
            files: Arc::clone(&files),
            passed: String::new(),
        };
        let mut session = two_sentence_diarized_session;

        run_queued(&files, &mut session, &mut taker, None).await;
        drop(srv.await);
        let result = rx.try_recv().expect("file result");
        assert_eq!(
            taker.passed,
            "Speaker 1: Hello there.\n\nSpeaker 2: Hi back."
        );
        let speakers = result.speakers.expect("two speakers attached");
        assert_eq!(speakers.speakers.len(), 2);
        assert_eq!(speakers.speakers[0].default_label, "Speaker 1");
        assert_eq!(speakers.speakers[1].default_label, "Speaker 2");

        // Case 2: one speaker -> no labels at all.
        drop(std::fs::remove_file(&sock));
        let srv2 = spawn_mock_diarizer(
            &sock,
            vec![SpeakerTurn {
                start: 0.0,
                end: 2.0,
                speaker: 0,
            }],
        );
        let (queued2, _write2) = job("files", "solo.txt");
        assert!(files.submit(queued2));
        files.set_pcm_tee(Arc::new(Mutex::new(vec![0u8; 3200])));
        taker.passed.clear();
        run_queued(&files, &mut session, &mut taker, None).await;
        drop(srv2.await);
        let result2 = rx.try_recv().expect("solo result");
        assert_eq!(taker.passed, "Hello there. Hi back.");
        assert!(
            result2.speakers.is_none(),
            "single speaker omits rename list"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    /// A speaker-labelled job, with a diarizer in `dir` when given, on a
    /// speech backend that sends `segments` (none from a model without word
    /// times) before its text.
    fn run_labelled(dir: Option<PathBuf>, segments: Vec<Segment>) -> (FileResult, String) {
        let files = Arc::new(FileJobs::default());
        files.set_backend_dir(dir.map(Into::into));
        let (tx, mut rx) = mpsc::unbounded_channel();
        files.announce_on(tx);
        let (queued, _write) = job("files", "interview.txt");
        assert!(files.submit(queued));
        files.set_pcm_tee(Arc::new(Mutex::new(vec![0u8; 3200])));
        let mut taker = Taker {
            files: Arc::clone(&files),
            passed: String::new(),
        };
        let mut session = move |events: mpsc::Sender<OrchestratorEvent>| -> Session {
            let segments = segments.clone();
            let run: crate::controller::SessionRun = Box::pin(async move {
                if !segments.is_empty() {
                    events
                        .send(OrchestratorEvent::Segments(segments))
                        .await
                        .unwrap();
                }
                events
                    .send(OrchestratorEvent::Final("Hello there.".into()))
                    .await
                    .unwrap();
                Ok(SessionOutcome::Completed {
                    transcript: "Hello there.".into(),
                })
            });
            (run, myna_core::StopHandle::default()).into()
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    run_queued(&files, &mut session, &mut taker, None),
                )
                .await
                .expect("the job ends");
            });
        (rx.try_recv().expect("a result"), taker.passed)
    }

    fn hello() -> Vec<Segment> {
        vec![Segment {
            start: 0.1,
            end: 0.8,
            text: "Hello there.".into(),
            score: None,
        }]
    }

    /// A diarizer's socket path that exists, in a provider directory of its own.
    fn diarizer_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-files-{tag}-{}", std::process::id()));
        let provider = dir.join("myna-diarization");
        std::fs::create_dir_all(&provider).unwrap();
        std::fs::write(
            provider.join("provider.env"),
            "PROVIDER_ID=d\nROLE=diarization\nUNIX_SOCKET=diarization.sock\n",
        )
        .unwrap();
        drop(std::os::unix::net::UnixListener::bind(
            provider.join("diarization.sock"),
        ));
        dir
    }

    /// A speech model older than word times (Parakeet before 2026-12-08)
    /// sends none: the text is saved unlabelled, and the result says why
    /// rather than leaving the person to guess.
    #[test]
    fn labels_on_a_model_without_word_times_say_so() {
        let dir = diarizer_dir("no-words");
        let (result, text) = run_labelled(Some(dir.clone()), Vec::new());
        drop(std::fs::remove_dir_all(&dir));
        assert_eq!(text, "Hello there.");
        assert!(result.ok);
        assert!(result.speakers.is_none());
        assert_eq!(
            result.message,
            "Speakers were not labelled: the speech model gives no word timings"
        );
    }

    #[test]
    fn labels_without_a_speaker_provider_say_so() {
        let (result, text) = run_labelled(None, hello());
        assert_eq!(text, "Hello there.");
        assert_eq!(
            result.message,
            "Speakers were not labelled: speaker identification is not installed"
        );
    }

    #[test]
    fn labels_whose_provider_fails_say_so() {
        // The socket exists but nothing listens on it.
        let dir = diarizer_dir("refused");
        let (result, text) = run_labelled(Some(dir.clone()), hello());
        drop(std::fs::remove_dir_all(&dir));
        assert_eq!(text, "Hello there.");
        assert_eq!(
            result.message,
            "Speakers were not labelled: speaker identification failed"
        );
    }
}
