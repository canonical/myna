//! Translation through `myna-bergamot`, kept running between calls.
//!
//! The model (a Firefox Translations student, run by bergamot-translator)
//! is loaded once by a child process that answers each line of text with
//! one line of translation, after saying `ready` once the model is built.
//! A dictation pays the load only when it is warmed.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Instant;

use myna_graphs::text_wire::Capability;

use crate::models::Manifest;
use crate::provider::{Model, Output, Params, Refused};

/// What a warm-up translates: the first sentence is the slow one.
const WARM_TEXT: &str = "Hello.";

/// The most words the model is given as one sentence. Past about thirty
/// without a sentence end, as speech models write a looped or unpunctuated
/// recording, it translates the start and then repeats the rest in the
/// language it was given.
const LONGEST: usize = 24;

const STOPS: [char; 4] = ['.', '!', '?', '\u{2026}'];
const PAUSES: [char; 3] = [',', ';', ':'];

/// `text` as the lines to translate: itself, unless a run of more than
/// [`LONGEST`] words has no sentence end, and then cut inside that run only,
/// after a comma in its second half or else at a word. The translator splits
/// sentences itself.
fn pieces(text: &str) -> Vec<String> {
    let mut words: Vec<(usize, &str)> = Vec::new();
    let mut from = None;
    for (at, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (from, c.is_whitespace()) {
            (None, false) => from = Some(at),
            (Some(start), true) => {
                words.push((start, text.get(start..at).unwrap_or_default()));
                from = None;
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let (mut start, mut run) = (0, 0);
    for (i, (_, word)) in words.iter().enumerate() {
        if word.ends_with(STOPS) {
            run = i + 1;
        } else if i + 1 - run > LONGEST {
            let next = (run..=i)
                .rev()
                .find(|j| {
                    j - run >= LONGEST / 2 && words.get(*j).is_some_and(|w| w.1.ends_with(PAUSES))
                })
                .map_or(i, |j| j + 1);
            let at = words.get(next).map_or(text.len(), |w| w.0);
            out.push(text.get(start..at).unwrap_or_default().trim().to_owned());
            (start, run) = (at, next);
        }
    }
    let rest = text.get(start..).unwrap_or_default().trim();
    if !rest.is_empty() {
        out.push(rest.to_owned());
    }
    out
}

#[derive(Debug)]
struct Worker {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    /// The model is built: it said `ready`.
    ready: bool,
}

const TIMED_OUT: &str = "timed out";

impl Worker {
    fn start(command: &[OsString]) -> Result<Self, Refused> {
        let failed = |e: std::io::Error| {
            myna_core::info_log!("text", "bergamot: {e}");
            Refused("the translator did not start".into())
        };
        let Some((program, args)) = command.split_first() else {
            return Err(Refused("the translator command is empty".into()));
        };
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(failed)?;
        let (child_stdin, child_stdout) = (child.stdin.take(), child.stdout.take());
        let (Some(stdin), Some(stdout)) = (child_stdin, child_stdout) else {
            return Err(Refused("the translator did not start".into()));
        };
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if send.send(line).is_err() {
                    return;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
            ready: false,
        })
    }

    /// Wait for the model to be built; a worker still loading at the
    /// deadline is kept for the next call to wait on.
    fn await_ready(&mut self, deadline: Instant) -> Result<(), Refused> {
        if self.ready {
            return Ok(());
        }
        match self.next(deadline)?.as_str() {
            "ready" => {
                self.ready = true;
                Ok(())
            }
            _ => Err(Refused("the translator did not start".into())),
        }
    }

    fn next(&mut self, deadline: Instant) -> Result<String, Refused> {
        let left = deadline.saturating_duration_since(Instant::now());
        self.lines.recv_timeout(left).map_err(|e| match e {
            RecvTimeoutError::Timeout => Refused(TIMED_OUT.into()),
            RecvTimeoutError::Disconnected => Refused("the translator exited".into()),
        })
    }

    fn translate(&mut self, text: &str, deadline: Instant) -> Result<String, Refused> {
        // One line in, one line out: a line break would be two requests.
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        writeln!(self.stdin, "{line}").map_err(|err| {
            myna_core::info_log!("text", "bergamot stdin write failed: {err}");
            Refused("the translator failed".into())
        })?;
        self.next(deadline)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.child.kill());
        if let Err(err) = self.child.wait() {
            myna_core::dbg_log!("text", "bergamot child wait failed: {err}");
        }
    }
}

#[derive(Debug)]
pub struct Bergamot {
    capability: Capability,
    argv: Vec<OsString>,
    /// Started on the first warm or run and kept while it loads, however
    /// many calls give up on it; dropped after a failure once ready, as a
    /// late answer would meet the next line.
    worker: Option<Worker>,
}

/// The translator `myna-bergamot` on `PATH` (`$SNAP/bin` in the snap), or
/// `MYNA_BERGAMOT`.
pub fn build(dir: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
    let binary = std::env::var_os("MYNA_BERGAMOT").unwrap_or_else(|| "myna-bergamot".into());
    with_binary(binary.into(), dir, manifest)
}

fn with_binary(binary: PathBuf, dir: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
    let config = dir.join(manifest.get("config")?);
    if !config.is_file() {
        return Err(format!("no {}", config.display()));
    }
    Ok(Box::new(Bergamot {
        capability: manifest.capability,
        argv: vec![binary.into(), "--model-config-paths".into(), config.into()],
        worker: None,
    }))
}

impl Bergamot {
    fn translate(&mut self, text: &str, deadline: Instant) -> Result<String, Refused> {
        let worker = match &mut self.worker {
            Some(worker) => worker,
            none => none.insert(Worker::start(&self.argv)?),
        };
        let loading = !worker.ready;
        let translated = worker
            .await_ready(deadline)
            .and_then(|()| worker.translate(text, deadline));
        let still_loading =
            loading && !worker.ready && translated == Err(Refused(TIMED_OUT.into()));
        if translated.is_err() && !still_loading {
            self.worker = None;
        }
        translated
    }
}

impl Model for Bergamot {
    fn capability(&self) -> Capability {
        self.capability.clone()
    }

    fn warm(&mut self, _: &Params, deadline: Instant) -> Result<(), Refused> {
        self.translate(WARM_TEXT, deadline).map(drop)
    }

    fn run(&mut self, text: &str, _: &Params, deadline: Instant) -> Result<Output, Refused> {
        if text.trim().is_empty() {
            return Ok(Output::text(text.to_owned()));
        }
        let mut out = Vec::new();
        for piece in pieces(text) {
            out.push(self.translate(&piece, deadline)?);
        }
        Ok(Output::text(out.join(" ")))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use super::*;

    /// The tests write a script and run it: a child forked in between by
    /// another test holds the script's write end, and the exec fails with
    /// "text file busy". One at a time.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A translator that upper-cases each line, after `ready`; one whose
    /// first line is `slow` sleeps instead of answering.
    fn translator(dir: &Path) -> PathBuf {
        let path = dir.join("fake-bergamot");
        let script = "#!/bin/sh\n[ \"$1\" = --model-config-paths ] && [ -f \"$2\" ] || exit 3\n\
            echo ready\nwhile read -r line; do\n  [ \"$line\" = slow ] && sleep 5\n  \
            echo \"$line\" | tr a-z A-Z\ndone\n";
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn manifest(config: &str) -> Manifest {
        serde_json::from_str(&format!(
            r#"{{"kind":"bergamot","id":"b","task":"text.translate","class":"translate","covers":{{"language":["en"],"to":["fr"]}},"config":"{config}"}}"#
        ))
        .unwrap()
    }

    #[test]
    fn a_long_run_without_a_sentence_end_is_cut_for_the_model() {
        let words = |n: usize| vec!["go"; n].join(" ");
        assert_eq!(pieces(&words(LONGEST)), [words(LONGEST)]);
        assert_eq!(pieces(&words(60)), [words(24), words(24), words(12)]);
        let spoken = format!("{}, {}", words(14), words(30));
        let cut = pieces(&spoken);
        assert_eq!(cut[0], format!("{},", words(14)));
        assert!(
            cut.iter().all(|p| p.split(' ').count() <= LONGEST),
            "{cut:?}"
        );
        assert_eq!(cut.join(" "), spoken);
        let after = format!("Dr. Smith said so. {}", words(30));
        assert_eq!(
            pieces(&after),
            [format!("Dr. Smith said so. {}", words(24)), words(6)]
        );
    }

    #[test]
    fn text_with_sentence_ends_goes_whole() {
        for text in [
            "Dr. Smith went home e.g. today",
            "Hello there. How are you?",
            "first line\nsecond line.",
        ] {
            assert_eq!(pieces(text), [text], "{text:?}");
        }
        assert_eq!(pieces("  "), Vec::<String>::new());
    }

    #[test]
    fn a_line_goes_in_and_a_line_comes_out_and_a_late_one_restarts_the_translator() {
        let _serial = one_at_a_time();
        let dir = std::env::temp_dir().join(format!("myna-bergamot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.yml"), "").unwrap();
        let binary = translator(&dir);
        assert!(with_binary(binary.clone(), &dir, manifest("absent.yml")).is_err());

        let mut model = with_binary(binary, &dir, manifest("config.yml")).unwrap();
        let soon = || Instant::now() + Duration::from_secs(5);
        let params = Params::new();
        model.warm(&params, soon()).unwrap();
        assert_eq!(
            model.run("good\nmorning", &params, soon()).unwrap().text,
            "GOOD MORNING"
        );
        assert_eq!(model.run("  ", &params, soon()).unwrap().text, "  ");

        let hurried = Instant::now() + Duration::from_millis(200);
        let late = model.run("slow", &params, hurried);
        assert_eq!(late, Err(Refused("timed out".into())));
        assert_eq!(model.run("again", &params, soon()).unwrap().text, "AGAIN");

        let mut broken = with_binary(dir.join("absent"), &dir, manifest("config.yml")).unwrap();
        let failed = broken.run("hi", &params, soon());
        assert_eq!(failed, Err(Refused("the translator did not start".into())));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A translator that answers each line with its number of words.
    #[test]
    fn a_long_unpunctuated_text_reaches_the_translator_in_lines_it_handles() {
        let _serial = one_at_a_time();
        let dir = std::env::temp_dir().join(format!("myna-bergamot-long-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.yml"), "").unwrap();
        let path = dir.join("count-bergamot");
        let script =
            "#!/bin/sh\necho ready\nwhile read -r line; do\n  echo \"$line\" | wc -w\ndone\n";
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut model = with_binary(path, &dir, manifest("config.yml")).unwrap();
        let text = vec!["leave the train"; 20].join(" ");
        let out = model
            .run(
                &text,
                &Params::new(),
                Instant::now() + Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(out.text, "24 24 12");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A translator that needs `load` seconds to say `ready`.
    fn slow_to_load(dir: &Path, load: &str) -> PathBuf {
        let path = dir.join("slow-bergamot");
        let script = format!(
            "#!/bin/sh\nsleep {load}\necho ready\nwhile read -r line; do\n  echo \"$line\" | tr a-z A-Z\ndone\n"
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_model_slower_to_load_than_one_deadline_is_waited_for_by_the_next_call() {
        let _serial = one_at_a_time();
        let dir = std::env::temp_dir().join(format!("myna-bergamot-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.yml"), "").unwrap();
        let binary = slow_to_load(&dir, "0.6");
        let mut model = with_binary(binary, &dir, manifest("config.yml")).unwrap();
        let params = Params::new();
        let hurried = || Instant::now() + Duration::from_millis(400);
        let first = model.run("hello", &params, hurried());
        assert_eq!(first, Err(Refused(TIMED_OUT.into())));
        let second = model.run("hello", &params, hurried());
        assert_eq!(second.unwrap().text, "HELLO");
        let started = Instant::now();
        assert_eq!(
            model.run("again", &params, hurried()).unwrap().text,
            "AGAIN"
        );
        assert!(started.elapsed() < Duration::from_millis(400));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_translator_that_loaded_and_then_failed_is_started_afresh() {
        let _serial = one_at_a_time();
        let dir = std::env::temp_dir().join(format!("myna-bergamot-dies-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.yml"), "").unwrap();
        let starts = dir.join("starts");
        let path = dir.join("dying-bergamot");
        let script = format!(
            "#!/bin/sh\necho start >> {}\nsleep 0.2\necho ready\nread -r line\nexit 1\n",
            starts.display()
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut model = with_binary(path, &dir, manifest("config.yml")).unwrap();
        let params = Params::new();
        let soon = || Instant::now() + Duration::from_secs(5);
        assert!(model.run("one", &params, soon()).is_err());
        assert!(model.run("two", &params, soon()).is_err());
        let started = std::fs::read_to_string(&starts).unwrap();
        assert_eq!(started.lines().count(), 2, "one start per call");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
