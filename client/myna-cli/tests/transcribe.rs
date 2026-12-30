//! `myna transcribe` and `myna process` against fake providers: a speech
//! provider speaking the IE115 wire, a diarization provider and a text
//! provider, each on a socket in a provider directory private to the test.
//! Decoding goes through `GStreamer`'s tools, so the tests that decode are gated
//! on `MYNA_GST_TESTS` like `myna-audio`'s media tests.

#![expect(
    clippy::print_stderr,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration test helpers"
)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixListener;
use tokio_tungstenite::tungstenite::Message;

/// What the fake speech provider was sent.
#[derive(Default)]
struct Heard {
    update: Option<Value>,
    audio_bytes: usize,
}

struct Machine {
    dir: TempDir,
    heard: Arc<Mutex<Heard>>,
}

fn serve(future: impl Future<Output = ()> + Send + 'static) {
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future);
    });
}

impl Machine {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let schemas = dir.path().join("schemas");
        for sub in ["schemas", "config", "run", "providers"] {
            std::fs::create_dir(dir.path().join(sub)).unwrap();
        }
        let compiled = Command::new("glib-compile-schemas")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../data/glib-2.0/schemas"
            ))
            .arg("--targetdir")
            .arg(&schemas)
            .status()
            .expect("glib-compile-schemas is installed where the suites run");
        assert!(compiled.success());
        Self {
            dir,
            heard: Arc::default(),
        }
    }

    fn providers(&self) -> PathBuf {
        self.dir.path().join("providers")
    }

    /// A provider's share: its descriptor, and the socket path to bind.
    fn share(&self, id: &str, role: Option<&str>) -> PathBuf {
        let share = self.providers().join(id);
        std::fs::create_dir_all(&share).unwrap();
        let role = role.map(|r| format!("ROLE={r}\n")).unwrap_or_default();
        std::fs::write(
            share.join("provider.env"),
            format!("PROVIDER_ID={id}\nUNIX_SOCKET=p.sock\n{role}"),
        )
        .unwrap();
        share.join("p.sock")
    }

    /// A speech provider that hears "hello there" in two timed words.
    fn speech(&self) {
        let listener = bind(&self.share("fake-speech", None));
        let heard = Arc::clone(&self.heard);
        serve(async move {
            let listener = UnixListener::from_std(listener).unwrap();
            while let Ok((stream, _)) = listener.accept().await {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(message)) = ws.next().await {
                    match message {
                        Message::Binary(audio) => heard.lock().unwrap().audio_bytes += audio.len(),
                        Message::Text(text) => {
                            let frame: Value = serde_json::from_str(&text).unwrap();
                            match frame["type"].as_str() {
                                Some("session.update") => {
                                    heard.lock().unwrap().update = Some(frame);
                                    let ready = json!({"type": "status", "state": "ready"});
                                    ws.send(Message::text(ready.to_string())).await.unwrap();
                                }
                                Some("input_audio_buffer.commit") => {
                                    let words = json!([
                                        {"start": 0.0, "end": 0.5, "text": "hello"},
                                        {"start": 0.6, "end": 1.5, "text": "there"},
                                    ]);
                                    for frame in [
                                        json!({"type": "conversation.item.input_audio_transcription.delta",
                                            "item_id": "i", "content_index": 0,
                                            "delta": "um hello there", "language": "en", "segments": words}),
                                        json!({"type": "conversation.item.input_audio_transcription.completed",
                                            "item_id": "i", "content_index": 0,
                                            "transcript": "um hello there", "language": "en", "segments": words}),
                                    ] {
                                        ws.send(Message::text(frame.to_string())).await.unwrap();
                                    }
                                }
                                _ => {}
                            }
                        }
                        Message::Ping(_)
                        | Message::Pong(_)
                        | Message::Close(_)
                        | Message::Frame(_) => {}
                    }
                }
            }
        });
    }

    /// A diarization provider hearing two voices.
    fn diarization(&self) {
        let listener = bind(&self.share("fake-diar", Some("diarization")));
        serve(async move {
            let listener = UnixListener::from_std(listener).unwrap();
            while let Ok((stream, _)) = listener.accept().await {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(message)) = ws.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let frame: Value = serde_json::from_str(&text).unwrap();
                    let reply = match frame["type"].as_str() {
                        Some("session.start") => json!({"type": "session.ready",
                            "protocol": "myna-diarization-v1", "mode": "offline"}),
                        Some("audio.commit") => json!({"type": "done", "turns": [
                            {"start": 0.0, "end": 0.55, "speaker": 0},
                            {"start": 0.55, "end": 2.0, "speaker": 1},
                        ]}),
                        _ => continue,
                    };
                    ws.send(Message::text(reply.to_string())).await.unwrap();
                }
            }
        });
    }

    /// A text provider with one English cleanup model that answers "Hello there."
    fn text(&self) {
        let listener = bind(&self.share("fake-text", Some("text")));
        serve(async move {
            let listener = UnixListener::from_std(listener).unwrap();
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let reply = if line.contains("capabilities") {
                    r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]}}]}"#.to_owned()
                } else if line.contains("warm") {
                    "{}".to_owned()
                } else {
                    json!({"text": "Hello there."}).to_string()
                };
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
    }

    fn spawn(&self, args: &[&str]) -> std::process::Child {
        Command::new(env!("CARGO_BIN_EXE_myna"))
            .args(args)
            .arg("--provider-dir")
            .arg(self.providers())
            .env_clear()
            // cargo llvm-cov collects the child's profile only through this.
            .envs(std::env::vars_os().filter(|(k, _)| k == "LLVM_PROFILE_FILE"))
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_RUNTIME_DIR", self.dir.path().join("run"))
            .env("GSETTINGS_SCHEMA_DIR", self.dir.path().join("schemas"))
            .env("GSETTINGS_BACKEND", "keyfile")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn myna(&self, args: &[&str], stdin: &str) -> Output {
        let mut child = self.spawn(args);
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// `myna <args> --json`: the one object on stdout, and the exit status.
    fn json(&self, args: &[&str], stdin: &str) -> (Value, i32, String) {
        let mut all = args.to_vec();
        all.push("--json");
        let out = self.myna(&all, stdin);
        let value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{all:?}: stdout is not JSON ({e}): {out:?}"));
        (
            value,
            out.status.code().unwrap(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

fn bind(path: &Path) -> std::os::unix::net::UnixListener {
    let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
    listener.set_nonblocking(true).unwrap();
    listener
}

fn gst() -> bool {
    let on = std::env::var_os("MYNA_GST_TESTS").is_some();
    if !on {
        eprintln!("skipped: MYNA_GST_TESTS is not set");
    }
    on
}

/// Two seconds of 16 kHz mono silence.
fn silence(dir: &Path) -> PathBuf {
    silence_of(dir, 64_000)
}

/// `bytes` of 16 kHz mono 16-bit silence as a WAV file.
fn silence_of(dir: &Path, bytes: usize) -> PathBuf {
    let data = vec![0_u8; bytes];
    let size = u32::try_from(bytes).unwrap();
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&16_000_u32.to_le_bytes());
    wav.extend_from_slice(&32_000_u32.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&size.to_le_bytes());
    wav.extend_from_slice(&data);
    let path = dir.join("talk ä.wav");
    std::fs::write(&path, wav).unwrap();
    path
}

#[test]
fn process_runs_stdin_through_the_setup_and_prints_the_result() {
    let m = Machine::new();
    m.text();
    let args = ["process", "--setup", "clean-and-tidy", "--language", "en"];
    let out = m.myna(&args, "um hello there\n");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "Hello there.\n");
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("hello"),
        "dictated text reached stderr"
    );

    let (json, code, _) = m.json(&args, "um hello there\n");
    assert_eq!(code, 0);
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["command"], "process");
    assert_eq!(json["setup"], "clean-and-tidy");
    assert_eq!(json["text"], "Hello there.");
    assert_eq!(json["processing"]["steps"][0]["model"], "t");
    assert_eq!(json["processing"]["steps"][0]["task"], "text.cleanup");
    assert!(json["processing"]["steps"][0].get("input").is_none());
}

#[test]
fn process_without_providers_passes_the_text_on_and_says_so() {
    let m = Machine::new();
    let (json, code, _) = m.json(
        &["process", "--setup", "clean-and-tidy", "--language", "en"],
        "as is",
    );
    assert_eq!(
        (code, &json["text"], &json["processing"]["skipped"]),
        (0, &json!("as is"), &json!(true))
    );
}

#[test]
fn an_unknown_setup_is_an_error_in_the_envelope() {
    let m = Machine::new();
    let (json, code, _) = m.json(&["process", "--setup", "nope"], "x");
    assert_eq!(code, 1);
    assert_eq!(json["error"]["code"], "unknown_setup");
    assert_eq!(json["command"], "process");
}

#[test]
fn transcribe_needs_a_file_that_exists() {
    let m = Machine::new();
    let (json, code, _) = m.json(&["transcribe", "/nonexistent/talk.wav"], "");
    assert_eq!((code, &json["error"]["code"]), (1, &json!("unreadable")));
    let (_, code, _) = m.json(&["transcribe"], "");
    assert_eq!(code, 2);
}

#[test]
fn transcribe_without_a_speech_provider_says_none_is_connected() {
    let m = Machine::new();
    let file = m.dir.path().join("a.wav");
    std::fs::write(&file, b"x").unwrap();
    let (json, code, _) = m.json(&["transcribe", file.to_str().unwrap()], "");
    assert_eq!((code, &json["error"]["code"]), (1, &json!("no_provider")));
}

#[test]
fn transcribe_streams_the_decoded_file_to_the_speech_provider() {
    if !gst() {
        return;
    }
    let m = Machine::new();
    m.speech();
    let file = silence(m.dir.path());
    let (json, code, stderr) = m.json(
        &["transcribe", file.to_str().unwrap(), "--language", "en"],
        "",
    );
    assert_eq!(code, 0, "{json} {stderr}");
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["command"], "transcribe");
    assert_eq!(json["text"], "um hello there");
    assert_eq!(json["language"], "en");
    assert_eq!(json["speech_provider"], "fake-speech");
    assert_eq!(json["speakers"], Value::Null);
    let seconds = json["audio_seconds"].as_f64().unwrap();
    assert!((seconds - 2.0).abs() < 0.1, "{seconds}");
    assert!(!stderr.contains("hello"), "dictated text reached stderr");

    let heard = m.heard.lock().unwrap();
    assert!(
        heard.audio_bytes.abs_diff(64_000) < 4_096,
        "{}",
        heard.audio_bytes
    );
    let update = heard.update.as_ref().unwrap();
    assert_eq!(
        update["session"]["audio"]["input"]["transcription"]["language"],
        "en"
    );
}

#[test]
fn transcribe_prints_plain_text_without_json() {
    if !gst() {
        return;
    }
    let m = Machine::new();
    m.speech();
    let file = silence(m.dir.path());
    let out = m.myna(&["transcribe", file.to_str().unwrap()], "");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "um hello there\n");
}

#[test]
fn transcribe_runs_the_setups_graph_on_what_was_heard() {
    if !gst() {
        return;
    }
    let m = Machine::new();
    m.speech();
    m.text();
    let file = silence(m.dir.path());
    let (json, code, stderr) = m.json(
        &[
            "transcribe",
            file.to_str().unwrap(),
            "--setup",
            "clean-and-tidy",
        ],
        "",
    );
    assert_eq!(code, 0, "{json} {stderr}");
    assert_eq!(json["text"], "Hello there.");
    assert_eq!(json["setup"], "clean-and-tidy");
    assert_eq!(json["processing"]["steps"][0]["model"], "t");
}

#[test]
fn transcribe_labels_the_speakers_when_asked() {
    if !gst() {
        return;
    }
    let m = Machine::new();
    m.speech();
    m.diarization();
    let file = silence(m.dir.path());
    let (json, code, stderr) = m.json(&["transcribe", file.to_str().unwrap(), "--diarize"], "");
    assert_eq!(code, 0, "{json} {stderr}");
    assert_eq!(json["speakers"], 2);
    let text = json["text"].as_str().unwrap();
    assert!(
        text.contains("Speaker 1") && text.contains("Speaker 2"),
        "{text}"
    );
    let heard = m.heard.lock().unwrap();
    let granularity = &heard.update.as_ref().unwrap()["session"]["audio"]["input"]["transcription"]
        ["timestamp_granularity"];
    assert_eq!(granularity, "word");
}

#[test]
fn asking_for_speakers_without_a_diarization_provider_fails() {
    if !gst() {
        return;
    }
    let m = Machine::new();
    m.speech();
    let file = silence(m.dir.path());
    let (json, code, _) = m.json(&["transcribe", file.to_str().unwrap(), "--diarize"], "");
    assert_eq!(
        (code, &json["error"]["code"]),
        (1, &json!("no_diarization"))
    );
}

/// Twenty minutes of 16 kHz mono 16-bit sound.
const LONG_BYTES: usize = 20 * 60 * 32_000;

/// The child's peak resident memory in kB, sampled until it exits.
fn peak_rss_kb(child: &mut std::process::Child) -> u64 {
    let status = format!("/proc/{}/status", child.id());
    let mut peak = 0;
    while child.try_wait().unwrap().is_none() {
        let Ok(text) = std::fs::read_to_string(&status) else {
            break;
        };
        let hwm = text
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok());
        peak = peak.max(hwm.unwrap_or(0));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    peak
}

#[test]
fn transcribe_holds_a_few_seconds_of_the_file_in_memory_not_all_of_it() {
    if !gst() {
        return;
    }
    // Twenty minutes: 38 MB of PCM, which read whole, doubled by its buffer and
    // copied for the session, took the client past 100 MB.
    let m = Machine::new();
    m.speech();
    let file = silence_of(m.dir.path(), LONG_BYTES);
    let mut child = m.spawn(&["transcribe", file.to_str().unwrap(), "--json"]);
    drop(child.stdin.take());
    let peak = peak_rss_kb(&mut child);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    eprintln!("peak resident memory: {peak} kB");
    assert!(peak < 40_000, "{peak} kB for a {LONG_BYTES} byte file");
    let heard = m.heard.lock().unwrap();
    assert_eq!(
        heard.audio_bytes, LONG_BYTES,
        "the provider heard every byte once"
    );
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["text"], "um hello there");
    assert!((json["audio_seconds"].as_f64().unwrap() - 1200.0).abs() < 0.01);
}
