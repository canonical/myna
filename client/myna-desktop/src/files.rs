//! Transcribing a file: Myna Settings, which is not confined, decodes it and
//! hands the daemon 16 kHz mono S16LE PCM on a pipe (`TranscribeFile`). The
//! daemon never opens the file, so its confinement does not grow. The job
//! runs as one dictation with the pipe as its source and the chosen setup's
//! steps; its outputs are the setup's clipboard and File outputs, else the
//! file's own text.

use std::os::fd::OwnedFd;
use std::sync::Mutex;

use bytes::Bytes;
use futures_util::StreamExt;
use gettextrs::gettext;
use myna_core::activity::Kind;
use myna_core::graphs::{Graph, Output, Sink};
use myna_core::history::Outcome as Ending;
use myna_core::{AudioFormat, CaptureHealth, CaptureHealthStream, PcmChunk};
use myna_orchestrator::backend::share::ResolveError;
use myna_orchestrator::{AudioSource, CaptureError, CaptureStream};
use myna_orchestrator::{BackendError, OrchestratorEvent, SessionOutcome};
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::activity::Tracker;
use crate::controller::{Session, SessionFactory};
use crate::process::pipeline::Processor;

/// One file to transcribe.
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
}

#[derive(Default)]
struct Jobs {
    /// Submitted, not yet started by a press.
    queued: Option<FileJob>,
    /// Running: its setup and text file.
    running: Option<(String, String)>,
    /// The pipe of the running job, until its session takes it.
    pcm: Option<OwnedFd>,
}

/// The one file job, from `TranscribeFile` to its result.
#[derive(Default)]
pub struct FileJobs {
    jobs: Mutex<Jobs>,
    announce: Mutex<Option<mpsc::UnboundedSender<FileResult>>>,
    queued: tokio::sync::Notify,
}

impl FileJobs {
    /// Results are published on `tx` once the bus serves them.
    pub fn announce_on(&self, tx: mpsc::UnboundedSender<FileResult>) {
        *self.announce.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    /// Queue `job`. False while another is queued or running.
    pub fn submit(&self, job: FileJob) -> bool {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        if jobs.queued.is_some() || jobs.running.is_some() {
            return false;
        }
        jobs.queued = Some(job);
        self.queued.notify_one();
        true
    }

    /// Resolves when a job has been queued since the last wait.
    pub async fn submitted(&self) {
        self.queued.notified().await;
    }

    /// Take a queued job as its run begins.
    pub fn begin(&self) -> bool {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(job) = jobs.queued.take() else {
            return false;
        };
        jobs.running = Some((job.setup, job.name));
        jobs.pcm = Some(job.pcm);
        true
    }

    /// The setup the queued or running job names.
    pub fn setup(&self) -> Option<String> {
        let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.queued
            .as_ref()
            .map(|job| job.setup.clone())
            .or_else(|| jobs.running.as_ref().map(|(setup, _)| setup.clone()))
    }

    /// The text file of the running job.
    pub fn running(&self) -> Option<String> {
        let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.running.as_ref().map(|(_, name)| name.clone())
    }

    /// The running job's pipe, once.
    pub fn take_pcm(&self) -> Option<OwnedFd> {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pcm
            .take()
    }

    /// The running job is over: publish how it went. `result.name` is
    /// the job's own.
    pub fn finish(&self, result: FileResult) {
        let name = {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.pcm = None;
            jobs.running.take().map(|(_, name)| name)
        };
        let Some(name) = name else { return };
        let announce = self.announce.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = announce.as_ref() {
            if tx.send(FileResult { name, ..result }).is_err() {
                myna_core::dbg_log!("files", "file result listener dropped");
            }
        }
    }
}

/// Run the jobs `files` queues, one after another, for as long as the
/// daemon lives. A file is no dictation: nothing here touches the indicator,
/// the cues or a text field; Settings' own window shows the job.
pub async fn serve(
    files: std::sync::Arc<FileJobs>,
    mut session: impl SessionFactory,
    mut processor: impl Processor,
    activity: Option<std::sync::Arc<Tracker>>,
) {
    loop {
        run_queued(&files, &mut session, &mut processor, activity.as_deref()).await;
        files.submitted().await;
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
    if let Some(activity) = activity {
        activity.base(Some(Kind::Transcribing));
    }
    let (events, mut heard) = mpsc::channel::<OrchestratorEvent>(64);
    let Session { run, .. } = session.start(events);
    tokio::pin!(run);
    let cancel = processor.cancel();
    let mut text = String::new();
    let mut failure: Option<String> = None;
    let mut cancelled = false;
    let mut done = None;
    let mut open = true;
    while open || done.is_none() {
        tokio::select! {
            event = heard.recv(), if open => match event {
                Some(OrchestratorEvent::Final(piece)) => crate::hold::append(&mut text, &piece),
                Some(OrchestratorEvent::Language(language)) => processor.heard_language(&language),
                Some(OrchestratorEvent::Error { failure: f, .. }) => {
                    failure.get_or_insert(f.headline);
                }
                Some(_) => {}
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
    if processor.holds() {
        processor.process(text.trim().to_owned()).await;
    } else {
        processor.passed(&text);
    }
    processor.finished(Ending::Typed, "").await;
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
pub struct PcmPipe {
    pipe: UnixStream,
}

impl PcmPipe {
    /// `fd` must be a socket or pipe end that Settings writes to.
    pub fn new(fd: OwnedFd) -> std::io::Result<Self> {
        let stream = std::os::unix::net::UnixStream::from(fd);
        stream.set_nonblocking(true)?;
        Ok(Self {
            pipe: UnixStream::from_std(stream)?,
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
        futures_util::stream::unfold(Some(self.pipe), move |pipe| async move {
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
            let next = (filled == CHUNK).then_some(pipe);
            Some((Ok(PcmChunk::new(Bytes::from(buf), format)), next))
        })
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::graphs::Graph;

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
        files: std::sync::Arc<FileJobs>,
        passed: String,
    }

    #[async_trait::async_trait]
    impl Processor for Taker {
        fn prepare(&mut self) {
            self.files.begin();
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
        let files = std::sync::Arc::new(FileJobs::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        files.announce_on(tx);
        let (queued, _write) = job("files", "talk.txt");
        assert!(files.submit(queued));
        let mut taker = Taker {
            files: files.clone(),
            passed: String::new(),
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
}
