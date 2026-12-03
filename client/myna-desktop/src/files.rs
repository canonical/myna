//! Transcribing a file: Myna Settings, which is not confined, decodes it and
//! hands the daemon 16 kHz mono S16LE PCM on a pipe (`TranscribeFile`). The
//! daemon never opens the file, so its confinement does not grow. The job
//! runs as one dictation with the pipe as its source and the chosen setup's
//! steps; its outputs are the file's own text and the setup's File outputs.

use std::os::fd::OwnedFd;
use std::sync::Mutex;

use bytes::Bytes;
use futures_util::StreamExt;
use myna_core::graphs::{Graph, Output, Sink};
use myna_core::{AudioFormat, CaptureHealth, CaptureHealthStream, PcmChunk};
use myna_orchestrator::{AudioSource, CaptureError, CaptureStream};
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::sync::mpsc;

/// One file to transcribe.
pub struct FileJob {
    /// The setup whose model and steps run it, of any kind.
    pub setup: String,
    /// Bare name of the text file the transcript is saved to.
    pub name: String,
    pub pcm: OwnedFd,
}

/// How a job ended, published as the `FileResult` property.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileResult {
    pub name: String,
    pub ok: bool,
    pub message: String,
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
        true
    }

    /// Take a queued job as its press begins.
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

    /// The running job is over: publish how it went.
    pub fn finish(&self, ok: bool, message: String) {
        let name = {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.pcm = None;
            jobs.running.take().map(|(_, name)| name)
        };
        let Some(name) = name else { return };
        let announce = self.announce.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = announce.as_ref() {
            let _ = tx.send(FileResult { name, ok, message });
        }
    }
}

/// `graph` for a file: the transcript's own text file, then the setup's File
/// outputs. Nothing is typed, copied or read aloud for a whole file.
pub fn for_file(mut graph: Graph, name: &str) -> Graph {
    let own = Output {
        sink: Sink::File { path: name.into() },
        steps: Vec::new(),
    };
    let others: Vec<Output> = graph
        .outputs
        .iter()
        .filter(|o| matches!(&o.sink, Sink::File { path } if path != name))
        .cloned()
        .collect();
    graph.outputs = std::iter::once(own).chain(others).collect();
    graph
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
            while filled < CHUNK {
                match pipe.read(&mut buf[filled..]).await {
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

    fn job(setup: &str, name: &str) -> (FileJob, std::os::fd::OwnedFd) {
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
        jobs.finish(true, String::new());
        jobs.finish(false, "again".into());
        let result = rx.try_recv().unwrap();
        assert_eq!(result.name, "a.txt");
        assert!(result.ok);
        assert!(rx.try_recv().is_err());
        assert_eq!(jobs.setup(), None);
        let (d, _wd) = job("s", "d.txt");
        assert!(jobs.submit(d), "free again");
    }

    #[test]
    fn a_file_saves_to_its_own_text_then_the_setups_files_only() {
        let mut graph = Graph::new("g", "G", Vec::new());
        graph.outputs = vec![
            Output {
                sink: Sink::Type,
                steps: Vec::new(),
            },
            Output {
                sink: Sink::Speak,
                steps: Vec::new(),
            },
            Output {
                sink: Sink::Clipboard,
                steps: Vec::new(),
            },
            Output {
                sink: Sink::File {
                    path: "log.txt".into(),
                },
                steps: Vec::new(),
            },
            Output {
                sink: Sink::File {
                    path: "talk.txt".into(),
                },
                steps: Vec::new(),
            },
        ];
        let sinks: Vec<Sink> = for_file(graph, "talk.txt")
            .outputs
            .into_iter()
            .map(|o| o.sink)
            .collect();
        assert_eq!(
            sinks,
            [
                Sink::File {
                    path: "talk.txt".into()
                },
                Sink::File {
                    path: "log.txt".into()
                }
            ]
        );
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
