//! The server is started before its model component is mounted when the snap
//! is installed first: it must wait for the file, not exit into systemd's
//! start limit.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn spawn(dir: &std::path::Path, model: &std::path::Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_myna-diarization"))
        .arg("--socket")
        .arg(dir.join("diarization.sock"))
        .arg("--model")
        .arg(model)
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn myna-diarization")
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("myna-diar-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn waits_while_the_model_is_missing() {
    let dir = scratch("wait");
    let mut child = spawn(&dir, &dir.join("absent/model.onnx"));
    std::thread::sleep(Duration::from_millis(1500));
    let status = child.try_wait().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(status.is_none(), "exited early with {status:?}");
}

#[test]
fn loads_once_the_model_appears() {
    let dir = scratch("appear");
    let model = dir.join("model.onnx");
    let mut child = spawn(&dir, &model);
    std::thread::sleep(Duration::from_millis(700));
    assert!(
        child.try_wait().unwrap().is_none(),
        "exited before the model"
    );
    std::fs::write(&model, b"not an onnx graph").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break Some(s);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut log = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut log)
        .unwrap();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
    let status = status.expect("never tried to load the model that appeared");
    assert!(log.contains("model arrived"), "{log}");
    assert!(!status.success(), "an unreadable model is a load error");
}
