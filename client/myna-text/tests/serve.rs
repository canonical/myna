//! The binary as a snap runs it: a socket, provider.env beside it, and
//! capabilities over the wire.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn the_daemon_shares_itself_as_a_text_provider_and_answers() {
    let dir = std::env::temp_dir().join(format!("myna-text-serve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let socket = dir.join("share").join("text.sock");
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_myna-text"))
        .args(["--socket", socket.to_str().unwrap(), "--share-provider"])
        .args(["--models", dir.join("models").to_str().unwrap()])
        .env("SNAP_NAME", "myna-text")
        .env("SNAP_INSTANCE_NAME", "myna-text_x")
        .stderr(Stdio::null())
        .spawn()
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
    daemon.kill().unwrap();
    daemon.wait().unwrap();

    assert_eq!(reply.trim(), r#"{"protocol":"myna-text-v1","models":[]}"#);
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
