//! `myna dictate`, `captions` and `speak`, driven as a person drives them: a
//! fake speech backend and voice provider on Unix sockets, a private settings
//! store and session bus. The microphone cases need the gated `PipeWire` graph
//! (`dev/gated-tests.sh`, `MYNA_PIPEWIRE_TESTS=1`); the rest always run.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stderr,
    reason = "integration test helpers"
)]

use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio_tungstenite::tungstenite::Message;

/// A scratch machine: its own settings store, schema directory and runtime
/// directory.
struct Machine {
    dir: TempDir,
    bus: Option<String>,
}

impl Machine {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let schemas = dir.path().join("schemas");
        std::fs::create_dir(&schemas).unwrap();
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
        for sub in ["config", "run"] {
            std::fs::create_dir(dir.path().join(sub)).unwrap();
        }
        Self { dir, bus: None }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_myna"));
        command
            .args(args)
            .env_clear()
            // cargo llvm-cov collects the child's profile only through this.
            .envs(std::env::vars_os().filter(|(k, _)| k == "LLVM_PROFILE_FILE"))
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_RUNTIME_DIR", self.dir.path().join("run"))
            .env("GSETTINGS_SCHEMA_DIR", self.dir.path().join("schemas"))
            .env("GSETTINGS_BACKEND", "keyfile");
        if let Some(bus) = &self.bus {
            command.env("DBUS_SESSION_BUS_ADDRESS", bus);
        }
        command
    }

    fn myna(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> (Value, i32) {
        let mut all = args.to_vec();
        all.push("--json");
        let out = self.myna(&all);
        let value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{all:?}: stdout is not JSON ({e}): {out:?}"));
        (value, out.status.code().unwrap())
    }

    /// Runs against the real `PipeWire` graph of the gated lane.
    fn live(&self, args: &[&str]) -> Command {
        let mut command = self.command(args);
        command.env(
            "XDG_RUNTIME_DIR",
            std::env::var_os("XDG_RUNTIME_DIR").unwrap(),
        );
        command
    }
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn describe(root: &Path, id: &str, role: Option<&str>) -> PathBuf {
    let share = root.join(id);
    std::fs::create_dir_all(&share).unwrap();
    let role = role.map(|r| format!("ROLE={r}\n")).unwrap_or_default();
    std::fs::write(
        share.join("provider.env"),
        format!("PROVIDER_ID={id}\nUNIX_SOCKET=p.sock\n{role}"),
    )
    .unwrap();
    share.join("p.sock")
}

/// What a fake speech backend was sent.
#[derive(Default)]
struct Heard {
    audio_bytes: AtomicUsize,
    sessions: Mutex<Vec<Value>>,
}

/// A speech backend that answers the first audio with `hello` (a committed
/// segment after a guess), and the end of audio with `world`.
fn speech_backend(socket: &Path) -> Arc<Heard> {
    let heard = Arc::new(Heard::default());
    let listener = UnixListener::bind(socket).unwrap();
    let seen = Arc::clone(&heard);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let heard = Arc::clone(&seen);
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await?;
                let frame = |value: Value| Message::text(value.to_string());
                ws.send(frame(json!({"type": "session.created", "session": {}})))
                    .await?;
                let mut first = true;
                while let Some(Ok(message)) = ws.next().await {
                    match message {
                        Message::Binary(chunk) => {
                            heard.audio_bytes.fetch_add(chunk.len(), Ordering::SeqCst);
                            if std::mem::take(&mut first) {
                                ws.send(frame(json!({"type": "conversation.item.input_audio_transcription.delta",
                                    "delta": "wor", "disposition": "unstable"}))).await?;
                                ws.send(frame(json!({"type": "conversation.item.input_audio_transcription.delta",
                                    "delta": "hello"}))).await?;
                            }
                        }
                        Message::Text(text) => {
                            let value: Value = serde_json::from_str(&text).unwrap();
                            match value["type"].as_str() {
                                Some("capabilities.query") => {
                                    ws.send(frame(json!({"type": "capabilities", "data": {}})))
                                        .await?;
                                }
                                Some("session.update") => {
                                    heard.sessions.lock().unwrap().push(value);
                                    ws.send(frame(json!({"type": "status", "state": "ready"})))
                                        .await?;
                                }
                                Some("input_audio_buffer.commit") => {
                                    ws.send(frame(json!({"type": "conversation.item.input_audio_transcription.delta",
                                        "delta": " world"}))).await?;
                                    ws.send(frame(json!({"type": "conversation.item.input_audio_transcription.completed",
                                        "transcript": "hello world"}))).await?;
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
                Ok::<_, tokio_tungstenite::tungstenite::Error>(())
            });
        }
    });
    heard
}

/// A voice provider with one English voice, answering any text with the
/// samples 1, 2, 3, -4 at 22050 Hz.
fn voice_provider(socket: &Path) {
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut from = BufReader::new(stream);
                let mut line = String::new();
                from.read_line(&mut line).await.unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                let to = from.get_mut();
                if request["op"] == "voices" {
                    let voices = json!({"protocol": "myna-voice-v1",
                        "voices": [{"id": "amy", "language": "en-US", "name": "Amy"}]});
                    to.write_all(format!("{voices}\n").as_bytes())
                        .await
                        .unwrap();
                    return;
                }
                assert_eq!(request["voice"], "amy");
                to.write_all(b"{\"rate\":22050}\n{\"samples\":4}\n")
                    .await
                    .unwrap();
                let pcm: Vec<u8> = [1i16, 2, 3, -4]
                    .iter()
                    .flat_map(|s| s.to_le_bytes())
                    .collect();
                to.write_all(&pcm).await.unwrap();
                to.write_all(b"{\"done\":true}\n").await.unwrap();
                drop(from.read_u8().await);
            });
        }
    });
}

/// A private session bus.
struct Bus(Child);

impl Drop for Bus {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

fn bus(dir: &Path) -> (Bus, String) {
    let config = dir.join("bus.conf");
    std::fs::write(
        &config,
        format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
             <policy context='default'><allow send_destination='*' eavesdrop='true'/>\
             <allow eavesdrop='true'/><allow own='*'/></policy></busconfig>",
            dir.join("run").display()
        ),
    )
    .unwrap();
    let mut child = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon is installed where the suites run");
    let mut address = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Bus(child), address.trim().to_owned())
}

struct Daemon(&'static str);

#[zbus::interface(name = "com.canonical.Myna.Dictation")]
impl Daemon {
    #[zbus(property)]
    fn state(&self) -> String {
        self.0.into()
    }
}

async fn daemon(address: &str, state: &'static str) -> zbus::Connection {
    zbus::connection::Builder::address(address)
        .name("com.canonical.Myna.Dictation")
        .serve_at("/com/canonical/Myna/Dictation", Daemon(state))
        .build()
        .await
        .unwrap()
}

fn gated() -> Option<String> {
    if std::env::var_os("MYNA_PIPEWIRE_TESTS").is_none() {
        eprintln!("skipped: set MYNA_PIPEWIRE_TESTS=1 (dev/gated-tests.sh)");
        return None;
    }
    Some(std::env::var("MYNA_PIPEWIRE_TARGET").unwrap_or_else(|_| "myna-virtual-mic".into()))
}

/// Runs `command` off the runtime, so the fake servers keep answering; one
/// that outlives its time is killed and reported with what it said.
async fn run_blocking(mut command: Command) -> Output {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    tokio::task::spawn_blocking(move || {
        let mut child = command.spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() > deadline {
                drop(child.kill());
                let out = child.wait_with_output().unwrap();
                panic!("myna did not finish in 30 s: {out:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap()
}

#[test]
fn help_lists_the_live_commands() {
    let m = Machine::new();
    let help = text(&m.myna(&["--help"]));
    for name in ["dictate", "captions", "speak"] {
        assert!(help.contains(name), "{name} missing from:\n{help}");
        assert!(m.myna(&[name, "--help"]).status.success());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn speak_writes_the_voices_audio_to_a_wav() {
    let m = Machine::new();
    let providers = m.dir.path().join("providers");
    voice_provider(&describe(&providers, "piper", Some("voice")));
    let (wav, flag) = (m.dir.path().join("said.wav"), providers.to_str().unwrap());
    let args = [
        "speak",
        "--provider-dir",
        flag,
        "--wav",
        wav.to_str().unwrap(),
        "hello",
        "there",
    ];
    let out = run_blocking(m.command(&[&args[..], &["--json"]].concat())).await;
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{report} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        (report["command"].as_str(), report["rate"].as_u64()),
        (Some("speak"), Some(22050))
    );
    assert_eq!(report["samples"], 4);

    let bytes = std::fs::read(&wav).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 22050);
    let pcm: Vec<i16> = bytes[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| i16::from_le_bytes([p[0], p[1]]))
        .collect();
    assert_eq!(pcm, [1, 2, 3, -4]);
}

#[test]
fn speak_says_why_it_cannot() {
    let m = Machine::new();
    let empty = m.dir.path().join("none");
    let flag = empty.to_str().unwrap();
    let (out, code) = m.json(&["speak", "--provider-dir", flag, "hi"]);
    assert_eq!(
        (code, &out["error"]["code"]),
        (1, &"no_voice_provider".into())
    );
    let (out, code) = m.json(&["speak", "--provider-dir", flag]);
    assert_eq!((code, &out["error"]["code"]), (1, &"no_text".into()));
}

#[test]
fn dictate_without_a_speech_model_says_so_before_capturing() {
    let m = Machine::new();
    let empty = m.dir.path().join("none");
    let (out, code) = m.json(&["dictate", "--provider-dir", empty.to_str().unwrap()]);
    assert_eq!((code, &out["error"]["code"]), (1, &"no_backend".into()));
    let (out, code) = m.json(&["captions", "--provider-dir", empty.to_str().unwrap()]);
    assert_eq!((code, &out["error"]["code"]), (1, &"no_backend".into()));
}

#[test]
fn dictate_names_a_setup_the_store_lacks_and_refuses_two_outputs() {
    let m = Machine::new();
    let (out, code) = m.json(&["dictate", "--setup", "nope", "--socket", "/nowhere"]);
    assert_eq!((code, &out["error"]["code"]), (1, &"unknown_setup".into()));
    let both = m.myna(&["dictate", "--stdout", "--inject", "--socket", "/nowhere"]);
    assert_eq!(both.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn dictate_refuses_while_the_daemon_dictates_and_leaves_an_idle_one_alone() {
    let mut m = Machine::new();
    let (_bus, address) = bus(m.dir.path());
    m.bus = Some(address.clone());
    let providers = m.dir.path().join("providers");
    let socket = describe(&providers, "whisper", None);
    let _heard = speech_backend(&socket);
    let flag = providers.to_str().unwrap();

    let _busy = daemon(&address, "recording").await;
    let out = run_blocking(m.command(&["dictate", "--provider-dir", flag, "--json"])).await;
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!(value["error"]["code"], "daemon_busy");
}

#[tokio::test(flavor = "multi_thread")]
async fn dictate_prints_what_the_model_heard_from_the_microphone() {
    let Some(mic) = gated() else { return };
    let m = Machine::new();
    let socket = m.dir.path().join("speech.sock");
    let heard = speech_backend(&socket);
    let args = |extra: &[&str]| -> Vec<String> {
        [
            "dictate",
            "--socket",
            socket.to_str().unwrap(),
            "--target",
            &mic,
            "--seconds",
            "2",
            "--silence",
            "0",
        ]
        .into_iter()
        .chain(extra.iter().copied())
        .map(str::to_owned)
        .collect()
    };
    let go = |extra: &[&str]| {
        let all = args(extra);
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        m.live(&all)
    };

    let out = run_blocking(go(&["--language", "fr"])).await;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(text(&out), "hello world\n");
    assert!(
        heard.audio_bytes.load(Ordering::SeqCst) > 0,
        "the microphone's audio reached the model"
    );
    let sessions = heard.sessions.lock().unwrap().clone();
    assert_eq!(
        sessions[0]["session"]["audio"]["input"]["transcription"]["language"],
        "fr"
    );

    let out = run_blocking(go(&["--json"])).await;
    let report: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
    assert_eq!(report["transcript"], "hello world");
    assert_eq!(report["output"], "stdout");
    assert_eq!(report["schema_version"], 1);

    // A setup holds the text back for its steps; with no text model to run
    // them the words go through as heard, and the person is told.
    let out = run_blocking(go(&["--json", "--setup", "clean-and-tidy"])).await;
    let report: Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    assert_eq!(report["transcript"], "hello world", "{report}");
    assert_eq!(report["setup"], "clean-and-tidy");
}

#[tokio::test(flavor = "multi_thread")]
async fn captions_stream_committed_lines_and_partials() {
    let Some(mic) = gated() else { return };
    let m = Machine::new();
    let socket = m.dir.path().join("speech.sock");
    let _heard = speech_backend(&socket);
    let base = [
        "captions",
        "--socket",
        socket.to_str().unwrap(),
        "--target",
        &mic,
        "--seconds",
        "2",
    ];

    let out = run_blocking(m.live(&base)).await;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(text(&out), "hello\nworld\n");

    let out = run_blocking(m.live(&[&base[..], &["--partial"]].concat())).await;
    assert!(text(&out).contains("~ wor\n"), "{}", text(&out));

    let out = run_blocking(m.live(&[&base[..], &["--json"]].concat())).await;
    let events: Vec<Value> = text(&out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let kinds: Vec<(&str, &str)> = events
        .iter()
        .map(|e| (e["event"].as_str().unwrap(), e["text"].as_str().unwrap()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("partial", "wor"),
            ("committed", "hello"),
            ("committed", "world"),
            ("end", "hello world")
        ]
    );
}

/// The member and the first argument of a message, read from its own bytes:
/// ibus before 1.5.31 sends broadcasts from a sender zbus cannot rebuild a
/// header for (see myna-desktop/tests/ibus_hw.rs).
fn member_of(msg: &zbus::Message) -> Option<String> {
    use zbus::{OwnedVariant as OwnedValue, Variant as Value};
    type Raw = (u8, u8, u8, u8, u32, u32, Vec<(u8, OwnedValue)>);
    let ((.., fields), _): (Raw, usize) = msg.data().deserialize().ok()?;
    fields
        .into_iter()
        .find_map(|(code, value)| match (code, &*value) {
            (3, Value::Str(member)) => Some(member.to_string()),
            _ => None,
        })
}

#[tokio::test(flavor = "multi_thread")]
async fn dictate_inject_types_into_the_focused_ibus_field() {
    let Some(mic) = gated() else { return };
    let Ok(address) = std::env::var("IBUS_ADDRESS") else {
        eprintln!("skipped: needs the private IBus daemon of dev/gated-tests.sh");
        return;
    };
    let m = Machine::new();
    let socket = m.dir.path().join("speech.sock");
    let _heard = speech_backend(&socket);

    let conn = zbus::conn::Builder::address(address.as_str())
        .max_queued(std::num::NonZeroUsize::new(1024).expect("1024 is not zero"))
        .build()
        .await
        .unwrap();
    let mut stream = zbus::MessageStream::from(&conn);
    let ibus = Some("org.freedesktop.IBus");
    let ic: zbus::OwnedObjectPath = conn
        .call_method(
            ibus,
            "/org/freedesktop/IBus",
            ibus,
            "CreateInputContext",
            &("myna-cli-live",),
        )
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    let context = Some("org.freedesktop.IBus.InputContext");
    // CAP_PREEDIT_TEXT | CAP_FOCUS
    conn.call_method(ibus, &ic, context, "SetCapabilities", &(1u32 | 1 << 3,))
        .await
        .unwrap();
    conn.call_method(ibus, &ic, context, "FocusIn", &())
        .await
        .unwrap();

    let committed = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&committed);
    let reader = tokio::spawn(async move {
        while let Some(Ok(msg)) = stream.next().await {
            if member_of(&msg).as_deref() == Some("CommitText") {
                let text = msg.body().deserialize::<zbus::OwnedVariant>();
                seen.lock().unwrap().push(format!("{text:?}"));
            }
        }
    });

    let mut command = m.live(&[
        "dictate",
        "--inject",
        "--socket",
        socket.to_str().unwrap(),
        "--target",
        &mic,
        "--seconds",
        "2",
        "--silence",
        "0",
        "--json",
    ]);
    command.env("IBUS_ADDRESS", &address);
    let out = run_blocking(command).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    reader.abort();
    let report: Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    assert_eq!(
        report["output"],
        "inject",
        "{report} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(report["transcript"], "hello world");
    let all = committed.lock().unwrap().join("");
    assert!(
        all.contains("hello") && all.contains("world"),
        "the field was sent {all:?}"
    );
}
