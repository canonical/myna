//! The server is started before its model component is mounted when the snap
//! is installed first: it must wait for the file, not exit into systemd's
//! start limit.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test helpers"
)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    lines: Receiver<String>,
    reader: Option<JoinHandle<String>>,
    dir: std::path::PathBuf,
}

impl Server {
    fn spawn(name: &str, model: &str) -> Self {
        Self::spawn_with(name, &[model])
    }

    fn spawn_with(name: &str, models: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!("myna-diar-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_myna-diarization"));
        command.arg("--socket").arg(dir.join("diarization.sock"));
        for model in models {
            command.arg("--model").arg(dir.join(model));
        }
        let mut child = command
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn myna-diarization");
        let stderr = child.stderr.take().unwrap();
        let (sender, lines) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut log = String::new();
            for line in BufReader::new(stderr).lines() {
                let line = line.expect("read server stderr");
                log.push_str(&line);
                log.push('\n');
                drop(sender.send(line));
            }
            log
        });
        Self {
            child,
            lines,
            reader: Some(reader),
            dir,
        }
    }

    fn wait_for_model_wait(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut log = String::new();
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    panic!("server never waited for the model: {error}\n{log}")
                });
            log.push_str(&line);
            log.push('\n');
            if line.starts_with("myna-diarization: waiting for ") {
                break;
            }
        }
        assert!(
            self.child.try_wait().unwrap().is_none(),
            "exited while model was missing\n{log}"
        );
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
        if let Some(reader) = self.reader.take() {
            drop(reader.join());
        }
        drop(std::fs::remove_dir_all(&self.dir));
    }
}

#[test]
fn waits_while_the_model_is_missing() {
    // The model's parent directory does not exist either, so the server must
    // wait for a file it cannot yet resolve at all.
    let mut server = Server::spawn("wait", "absent/model.onnx");
    server.wait_for_model_wait();
    // Stay silent past several 500 ms poll intervals: a server that logged
    // once and then exited (or slept a single cycle) must not pass.
    match server.lines.recv_timeout(Duration::from_millis(1500)) {
        Err(RecvTimeoutError::Timeout) => {}
        Ok(line) => panic!("logged while the model stayed missing: {line}"),
        Err(RecvTimeoutError::Disconnected) => {
            panic!("exited while the model stayed missing")
        }
    }
    assert!(
        server.child.try_wait().unwrap().is_none(),
        "exited while the model stayed missing"
    );
}

#[test]
fn loads_once_the_model_appears() {
    let mut server = Server::spawn("appear", "model.onnx");
    server.wait_for_model_wait();
    std::fs::write(server.dir.join("model.onnx"), b"not an onnx graph").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "never tried to load the model that appeared"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    let log = server.reader.take().unwrap().join().unwrap();
    assert!(log.contains("model arrived"), "{log}");
    assert!(!status.success(), "an unreadable model is a load error");
}

#[test]
fn loads_the_first_candidate_that_exists() {
    let mut server = Server::spawn_with("first", &["user.onnx", "system.onnx"]);
    server.wait_for_model_wait();
    std::fs::write(server.dir.join("system.onnx"), b"not an onnx graph").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "never tried the second model");
        std::thread::sleep(Duration::from_millis(100));
    }
    let log = server.reader.take().unwrap().join().unwrap();
    assert!(
        log.contains("waiting for") && log.contains("user.onnx"),
        "{log}"
    );
    assert!(log.contains("model arrived"), "{log}");
}
