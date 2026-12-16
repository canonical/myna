//! The server is started before its model component is mounted when the snap
//! is installed first: it must wait for the file, not exit into systemd's
//! start limit.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    lines: Receiver<String>,
    reader: Option<JoinHandle<String>>,
    dir: std::path::PathBuf,
}

impl Server {
    fn spawn(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("myna-diar-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_myna-diarization"))
            .arg("--socket")
            .arg(dir.join("diarization.sock"))
            .arg("--model")
            .arg(dir.join("model.onnx"))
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
                let _ = sender.send(line);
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
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn waits_while_the_model_is_missing() {
    let mut server = Server::spawn("wait");
    server.wait_for_model_wait();
}

#[test]
fn loads_once_the_model_appears() {
    let mut server = Server::spawn("appear");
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
