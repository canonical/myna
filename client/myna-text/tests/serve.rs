//! The binary as a snap runs it: a socket, provider.env beside it, and
//! capabilities over the wire.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The binary under test.
struct Daemon(Child);

impl Daemon {
    fn spawn(command: &mut Command) -> std::io::Result<Self> {
        command.spawn().map(Daemon)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

#[test]
fn a_test_that_fails_leaves_no_daemon() {
    let dir = std::env::temp_dir().join(format!("myna-text-leak-{}", std::process::id()));
    let mut command = Command::new(env!("CARGO_BIN_EXE_myna-text"));
    command
        .args(["--socket", dir.join("text.sock").to_str().unwrap()])
        .args(["--models", dir.join("models").to_str().unwrap()])
        .stderr(Stdio::null());
    let mut pid = 0;
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let daemon = Daemon::spawn(&mut command).unwrap();
        pid = daemon.0.id();
        panic!("the test body fails");
    }));
    assert!(failed.is_err());
    let survived = std::path::Path::new(&format!("/proc/{pid}")).exists();
    if survived {
        drop(Command::new("kill").arg(pid.to_string()).status());
    }
    drop(std::fs::remove_dir_all(&dir));
    assert!(!survived, "the daemon outlived the failed test");
}

#[test]
fn the_daemon_shares_itself_as_a_text_provider_and_answers() {
    let dir = std::env::temp_dir().join(format!("myna-text-serve-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    let socket = dir.join("share").join("text.sock");
    let catalog = dir.join("catalog");
    std::fs::create_dir_all(catalog.join("model-x")).unwrap();
    let manifest = r#"{"kind":"opencc","id":"x","task":"text.script","class":"transcode"}"#;
    std::fs::write(catalog.join("model-x/myna-text-model.json"), manifest).unwrap();
    let tasks = r#"[{"task":"text.script","label":"Script","description":"D."}]"#;
    std::fs::write(catalog.join("tasks.json"), tasks).unwrap();
    let daemon = Daemon::spawn(
        Command::new(env!("CARGO_BIN_EXE_myna-text"))
            .args(["--socket", socket.to_str().unwrap(), "--share-provider"])
            .args(["--models", dir.join("models").to_str().unwrap()])
            .args(["--catalog", catalog.to_str().unwrap()])
            .env("SNAP_NAME", "myna-text")
            .env("SNAP_INSTANCE_NAME", "myna-text_x")
            .stderr(Stdio::null()),
    )
    .unwrap();
    let started = Instant::now();
    let stream = loop {
        match UnixStream::connect(&socket) {
            Ok(stream) => break stream,
            Err(_) if started.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("no socket: {e}"),
        }
    };
    (&stream).write_all(b"{\"op\":\"capabilities\"}\n").unwrap();
    let mut reply = String::new();
    BufReader::new(&stream).read_line(&mut reply).unwrap();
    drop(daemon);

    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["protocol"], "myna-text-v1");
    assert_eq!(reply["models"][0]["install"], "model-x");
    assert_eq!(reply["tasks"][0]["label"], "Script");
    let env = std::fs::read_to_string(dir.join("share").join("provider.env")).unwrap();
    assert_eq!(
        env,
        "SNAP_NAME=myna-text\nSNAP_INSTANCE_NAME=myna-text_x\nUNIX_SOCKET=text.sock\nMYNA_ROLE=text\n"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_bad_flag_is_a_usage_error() {
    let status = Command::new(env!("CARGO_BIN_EXE_myna-text"))
        .args(["--models"])
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
}
