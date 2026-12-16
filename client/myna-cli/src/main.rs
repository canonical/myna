#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI testbed prints dictation output, corpus results, and errors"
)]

//! `myna-testbed` - drives backend sessions from WAV clips, a corpus or the
//! microphone. It wires the three boundary mocks to the wire-agnostic FSM and
//! runs push-to-talk against a real backend:
//!
//! ```text
//!   StdinTrigger ──press/release──▶ ┌─────────────┐
//!   WavFileSource ──PCM chunks────▶ │  FSM driver │ ──WS/UDS──▶ myna-server
//!   StdoutSink   ◀──transcript────  └─────────────┘
//! ```
//!
//! Run it against a live Python `myna-server` (any adapter):
//!
//! ```text
//!   myna-server --adapter fake --socket /tmp/myna.sock &
//!   myna-testbed --socket /tmp/myna.sock --clip corpus/english/audio/<id>.wav
//!   myna-testbed --socket /tmp/myna.sock --mic          # live microphone
//! ```
//!
//! Press Enter to start an utterance, Enter again to stop (or let the clip play
//! out); the transcript prints. `Ctrl-D` quits. `--corpus <dir>` cycles through
//! a corpus manifest instead of a single clip. `--mic` captures live audio via
//! `myna-audio` (native `PipeWire` backend): capture starts at press and buffers in
//! the pre-ready ring while the model loads, so nothing said is lost.

mod convert;

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use async_trait::async_trait;
use myna_audio::{AudioStats, CaptureSource, PipeWireBackend};
use myna_core::{AudioFormat, SessionConfig};
use myna_orchestrator::backend::share::BackendSocket;
use myna_orchestrator::{
    BackendClient, SessionOutcome, StdinTrigger, StdoutSink, TextSink, Trigger, TriggerEdge,
    WavFileSource, WsUnixBackend, WsUnixIe115Backend, run_dictation,
};
use tokio::sync::watch;

struct Args {
    socket: PathBuf,
    clips: Vec<Clip>,
    mic: bool,
    target: Option<String>,
    language: Option<String>,
    vocabulary: Vec<String>,
    realtime: bool,
    dialect: Dialect,
    show_unstable: bool,
    /// `--mode`; `None` defers to the user's choice, then the backend.
    mode: Option<myna_core::StreamingMode>,
}

#[derive(Clone, Copy, PartialEq)]
enum Dialect {
    /// The internal `myna.core` wire (`session.start` / `transcription.*`).
    Internal,
    /// The OpenAI-Realtime-shaped IE115 wire (`session.update` / `status` /
    /// `conversation.item.input_audio_transcription.*`) — plan T43.
    Ie115,
}

struct Clip {
    path: PathBuf,
    reference: Option<String>,
}

const USAGE: &str = "\
myna-testbed - drive a backend session from WAV clips, a corpus or the microphone

USAGE:
    myna-testbed (--socket <path> | --backend-dir <d>) (--clip <wav> | --corpus <dir> | --mic) [options]

OPTIONS:
    --socket <path>    Unix socket of a running myna-server
    --backend-dir <d>  directory to find the backend socket under
                       (<d>/*/provider.env - how the snap wires the `backend`
                       content share). One of these two is required.
    --clip <wav>       a single PCM WAV clip to dictate (repeatable); any rate,
                       channel count or integer width, converted to 16 kHz mono
    --corpus <dir>     a corpus dir with manifest.json; cycles its clips
    --mic              capture the live microphone (myna-audio / native PipeWire)
    --target <node>    PipeWire node.name to capture from (with --mic)
    --list-devices     list input devices (stable node.name + label) and exit;
                       stays live — plug/unplug updates the list until Ctrl-C
    --language <lang>  language hint sent in the session config (e.g. en)
    --vocabulary <word> name or phrase the backend should bias recognition
                       toward (repeatable; e.g. --vocabulary Siobhan)
    --dialect <name>   wire dialect: `internal` (default) or `ie115`
    --show-unstable    display unstable hypothesis deltas as `~` lines
                       (streaming mode; off by default — FR-007)
    --mode <mode>      transcription mode: `streaming` or `batch`; overrides
                       the persisted setting, which overrides the backend's
                       own mode
    --realtime         pace clips at real time, like a microphone (default: as
                       fast as the backend takes them)
    -h, --help         show this help
";

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut socket = None;
    let mut backend_dir = None;
    let mut clips = Vec::new();
    let mut mic = false;
    let mut target = None;
    let mut language = None;
    let mut vocabulary = Vec::new();
    let mut realtime = false;
    let mut dialect = Dialect::Internal;
    let mut show_unstable = false;
    let mut mode = None;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--socket" => socket = Some(PathBuf::from(next(&mut it, "--socket")?)),
            "--backend-dir" => backend_dir = Some(PathBuf::from(next(&mut it, "--backend-dir")?)),
            "--clip" => clips.push(Clip {
                path: PathBuf::from(next(&mut it, "--clip")?),
                reference: None,
            }),
            "--corpus" => load_corpus(&PathBuf::from(next(&mut it, "--corpus")?), &mut clips)?,
            "--mic" => mic = true,
            "--target" => target = Some(next(&mut it, "--target")?),
            "--language" => language = Some(next(&mut it, "--language")?),
            "--vocabulary" => vocabulary.push(next(&mut it, "--vocabulary")?),
            "--dialect" => {
                dialect = match next(&mut it, "--dialect")?.as_str() {
                    "internal" => Dialect::Internal,
                    "ie115" => Dialect::Ie115,
                    other => return Err(format!("unknown dialect: {other} (want internal|ie115)")),
                }
            }
            "--show-unstable" => show_unstable = true,
            "--mode" => {
                mode = Some(match next(&mut it, "--mode")?.as_str() {
                    "streaming" => myna_core::StreamingMode::Streaming,
                    "batch" => myna_core::StreamingMode::Batch,
                    other => return Err(format!("unknown mode: {other} (want streaming|batch)")),
                });
            }
            "--realtime" => realtime = true,
            other => return Err(format!("unknown argument: {other}\n\n{USAGE}")),
        }
    }
    let backend = BackendSocket::from_flags(socket, backend_dir)?
        .ok_or_else(|| format!("--socket or --backend-dir is required\n\n{USAGE}"))?;
    if mic && !clips.is_empty() {
        return Err("--mic and --clip/--corpus are mutually exclusive".into());
    }
    if !mic && clips.is_empty() {
        return Err(format!(
            "one of --clip / --corpus / --mic is required\n\n{USAGE}"
        ));
    }
    if target.is_some() && !mic {
        return Err("--target only applies to --mic".into());
    }
    let socket = resolve_socket(&backend)?;

    Ok(Args {
        socket,
        clips,
        mic,
        target,
        language,
        vocabulary,
        realtime,
        dialect,
        show_unstable,
        mode,
    })
}

/// The socket to use; on failure, the translated headline and, on the next
/// line, the untranslated detail naming where it looked.
fn resolve_socket(backend: &BackendSocket) -> Result<PathBuf, String> {
    let provider = backend.resolve().map_err(|e| match backend {
        BackendSocket::Search(dir) => format!("{}\n{}: {e}", e.headline(), dir.display()),
        BackendSocket::Fixed(_) => format!("{}\n{e}", e.headline()),
    })?;
    Ok(provider.socket)
}

/// A clip as a source in the format the backend takes, whatever it was
/// recorded in.
fn open_clip(path: &std::path::Path) -> Result<WavFileSource, String> {
    use myna_orchestrator::AudioSource as _;
    let wav =
        WavFileSource::new(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let target = AudioFormat::default();
    let pcm = convert::convert(wav.format(), wav.pcm(), target)
        .map_err(|e| format!("cannot convert {}: {e}", path.display()))?;
    Ok(WavFileSource::from_pcm(target, pcm.into()))
}

fn next(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

/// Read a corpus `manifest.json` (schema-v1, as written by
/// `myna-bench download-corpus`) and append its clips.
///
/// Every clip is hashed against the digest the manifest records. Audio that
/// is not what the manifest says it is stops the run: a transcript printed
/// beside the wrong reference is worse than no transcript.
fn load_corpus(dir: &std::path::Path, clips: &mut Vec<Clip>) -> Result<(), String> {
    let manifest = dir.join("manifest.json");
    let text =
        std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let doc: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let corpus_id = doc
        .get("corpus_id")
        .and_then(|c| c.as_str())
        .ok_or_else(|| {
            format!(
                "{}: no corpus_id - regenerate the corpus",
                manifest.display()
            )
        })?;
    let entries = doc
        .get("clips")
        .and_then(|c| c.as_array())
        .ok_or("manifest has no clips[]")?;
    let mut drifted = Vec::new();
    for entry in entries {
        let rel = entry
            .get("path")
            .and_then(|p| p.as_str())
            .ok_or("clip missing path")?;
        let id = entry.get("id").and_then(|i| i.as_str()).unwrap_or(rel);
        let recorded = entry
            .get("sha256")
            .and_then(|s| s.as_str())
            .ok_or_else(|| {
                format!(
                    "{}: clip {id} records no sha256 - regenerate the corpus",
                    manifest.display()
                )
            })?;
        let path = dir.join(rel);
        let found = sha256_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if found != recorded {
            drifted.push(format!(
                "  {id}: {} != {}",
                found.get(..16).unwrap_or(&found),
                recorded.get(..16).unwrap_or(recorded)
            ));
        }
        clips.push(Clip {
            path,
            reference: entry.get("text").and_then(|t| t.as_str()).map(String::from),
        });
    }
    if !drifted.is_empty() {
        return Err(format!(
            "{}: {} clip(s) are not what the manifest records - regenerate the corpus\n{}",
            manifest.display(),
            drifted.len(),
            drifted.join("\n")
        ));
    }
    if clips.is_empty() {
        return Err("corpus manifest lists no clips".into());
    }
    println!("corpus {corpus_id} ({} clips)", entries.len());
    Ok(())
}

fn sha256_file(path: &std::path::Path) -> Result<String, std::io::Error> {
    use sha2::{Digest as _, Sha256};

    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write as _;
        let _written = write!(acc, "{b:02x}");
        acc
    }))
}

#[tokio::main]
async fn main() -> ExitCode {
    // Standalone action: list input devices and exit (no socket needed).
    if std::env::args().skip(1).any(|a| a == "--list-devices") {
        return list_devices().await;
    }

    let args = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    // Same wire-agnostic run loop, either dialect: the FSM (and this driver)
    // don't change — only the BackendClient does (plan T43).
    match args.dialect {
        Dialect::Internal => dictate(WsUnixBackend::new(&args.socket), &args).await,
        Dialect::Ie115 => dictate(WsUnixIe115Backend::new(&args.socket), &args).await,
    }
}

/// `--list-devices`: print the live input-device list (stable `node.name` +
/// human label) and keep updating it as devices appear/disappear until Ctrl-C
/// (feature 002-native-pipewire-backend, US4).
async fn list_devices() -> ExitCode {
    let devices = match myna_audio::InputDevices::new() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cannot enumerate input devices: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut watch = devices.watch();
    // Give the registry a beat to deliver the initial set.
    drop(tokio::time::timeout(Duration::from_millis(500), watch.changed()).await);
    println!("input devices (Ctrl-C to stop watching):");
    let render = |list: &[myna_audio::InputDevice]| {
        if list.is_empty() {
            println!("  (none)");
        }
        for d in list {
            println!("  {}\t{}", d.node_name, d.label);
        }
    };
    render(&devices.list());
    loop {
        if watch.changed().await.is_err() {
            break;
        }
        println!("── devices changed ──");
        render(&devices.list());
    }
    ExitCode::SUCCESS
}

// ── VU meter ────────────────────────────────────────────────────────────────

/// Number of block-columns in the meter bar.
const METER_COLS: usize = 32;

/// Renders a live VU meter on the current terminal line (overwrites with `\r`).
/// Uses RMS for the fill level (smooth) and marks the per-chunk peak with `▎`.
/// Runs until the stats sender is dropped (i.e. the `CaptureSource` is done).
async fn render_meter(mut stats: watch::Receiver<AudioStats>) {
    loop {
        if stats.changed().await.is_err() {
            break;
        }
        let s = *stats.borrow_and_update();

        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            clippy::cast_sign_loss,
            reason = "normalized 0.0..=1.0 meter level to terminal column index"
        )]
        let (filled, peak_col) = (
            (s.rms.clamp(0.0, 1.0) * METER_COLS as f32).round() as usize,
            (s.peak.clamp(0.0, 1.0) * METER_COLS as f32).round() as usize,
        );
        let bar: String = (0..METER_COLS)
            .map(|i| {
                if i < filled {
                    '█'
                } else if i == peak_col && peak_col >= filled {
                    '▎' // per-chunk peak needle
                } else {
                    '░'
                }
            })
            .collect();

        let db = if s.rms > 1e-7 {
            20.0 * s.rms.log10()
        } else {
            -99.0f32
        };
        let clip = if s.clipped { '!' } else { ' ' };
        print!("\r   ▐{bar}▌ {db:>5.1} dBFS{clip}");
        if let Err(err) = std::io::stdout().flush() {
            myna_core::dbg_log!("cli", "stdout flush failed: {err}");
        }
    }
    // Leave the line clean so subsequent output isn't garbled.
    print!("\r\x1b[2K");
    if let Err(err) = std::io::stdout().flush() {
        myna_core::dbg_log!("cli", "stdout flush failed: {err}");
    }
}

/// T036 (feature 007): drops `Unstable` hypothesis events unless the user
/// opted in with --show-unstable. Committed text always passes through.
struct UnstableFilter<T> {
    inner: T,
    show_unstable: bool,
}

#[async_trait]
impl<T: TextSink> TextSink for UnstableFilter<T> {
    async fn emit(&mut self, event: myna_orchestrator::fsm::OrchestratorEvent) {
        if !self.show_unstable
            && matches!(
                event,
                myna_orchestrator::fsm::OrchestratorEvent::Unstable(_)
            )
        {
            return; // FR-007: unstable text is never shown by default
        }
        self.inner.emit(event).await;
    }
}

/// T038 (feature 007): batch display mode — progressive committed `Final`
/// segments are swallowed; the terminal `Done` (full transcript) is the only
/// text shown. Unstable/AudioDropped/lifecycle still pass through.
struct BatchDisplay<T>(T);

#[async_trait]
impl<T: TextSink> TextSink for BatchDisplay<T> {
    async fn emit(&mut self, event: myna_orchestrator::fsm::OrchestratorEvent) {
        if matches!(event, myna_orchestrator::fsm::OrchestratorEvent::Final(_)) {
            return;
        }
        self.0.emit(event).await;
    }
}

/// Wraps [`StdoutSink`] and clears the VU-meter line before each `println!` so
/// the meter and session events don't overprint each other.
struct MicMeterSink(StdoutSink);

#[async_trait]
impl TextSink for MicMeterSink {
    async fn emit(&mut self, event: myna_orchestrator::fsm::OrchestratorEvent) {
        // Erase whatever the meter drew on this line.
        print!("\r\x1b[2K");
        if let Err(err) = std::io::stdout().flush() {
            myna_core::dbg_log!("cli", "stdout flush failed: {err}");
        }
        self.0.emit(event).await;
    }
}

// ── dictation entry points ───────────────────────────────────────────────────

/// The push-to-talk loop, generic over the backend dialect.
async fn dictate<B: BackendClient>(backend: B, args: &Args) -> ExitCode {
    if args.mic {
        dictate_mic(backend, args).await
    } else {
        dictate_clips(backend, args).await
    }
}

/// The mode the clips run in and why: `--mode`, else the user's stored
/// choice, else the backend's own. The backend is asked only when it decides.
async fn clip_mode(
    flag: Option<myna_core::StreamingMode>,
    stored: impl FnOnce() -> Option<myna_core::StreamingMode>,
    socket: &std::path::Path,
) -> (myna_core::StreamingMode, String) {
    if let Some(mode) = flag {
        return (mode, format!("streaming-mode {mode:?}, from --mode"));
    }
    let stored = stored();
    let streams = match stored {
        Some(_) => None,
        None => match myna_orchestrator::query_capabilities(socket).await {
            Ok(caps) => caps.streaming,
            Err(e) => {
                eprintln!("(capabilities query failed: {e})");
                None
            }
        },
    };
    let mode = myna_core::effective_mode(stored, streams);
    (mode.mode, mode.to_string())
}

/// Path to the `GLib` keyfile settings store, matching `myna_settings::settings::store_path`
/// without pulling GLib/GIO into `myna-cli`.
fn settings_store_path_from(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let config_dir = if env("GSETTINGS_BACKEND").as_deref() == Some(std::ffi::OsStr::new("keyfile"))
    {
        env("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env("HOME").map(|home| PathBuf::from(home).join(".config")))?
    } else {
        env("SNAP_USER_COMMON")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|home| PathBuf::from(home).join("snap/myna/common")))?
            .join(".config")
    };
    Some(config_dir.join("glib-2.0/settings/keyfile"))
}

/// Read `streaming-mode` from `[com/canonical/myna/dictation]` in a `GLib`
/// keyfile settings store.
fn parse_keyfile_streaming_mode(contents: &str) -> Option<myna_core::StreamingMode> {
    let mut in_group = false;
    for raw in contents.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(group) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            in_group = group == "com/canonical/myna/dictation";
            continue;
        }
        if !in_group {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "streaming-mode" {
            continue;
        }
        let raw_value = value.trim();
        let unquoted = raw_value
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .or_else(|| {
                raw_value
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
            })
            .unwrap_or(raw_value);
        return match unquoted {
            "streaming" => Some(myna_core::StreamingMode::Streaming),
            "batch" => Some(myna_core::StreamingMode::Batch),
            _ => None,
        };
    }
    None
}

fn stored_streaming_mode() -> Option<myna_core::StreamingMode> {
    let path = settings_store_path_from(|name| std::env::var_os(name))?;
    let contents = std::fs::read_to_string(path).ok()?;
    parse_keyfile_streaming_mode(&contents)
}

/// Batch clip mode: run each clip in sequence and exit — no trigger needed.
async fn dictate_clips<B: BackendClient>(backend: B, args: &Args) -> ExitCode {
    let n = args.clips.len();
    let plural = if n == 1 { "" } else { "s" };
    println!("dictating {n} clip{plural} to {}", args.socket.display());

    let (mode, reason) = clip_mode(args.mode, stored_streaming_mode, &args.socket).await;
    println!("mode: {reason}");
    let mut streaming_sink = UnstableFilter {
        inner: StdoutSink,
        show_unstable: args.show_unstable,
    };
    let mut batch_sink = BatchDisplay(UnstableFilter {
        inner: StdoutSink,
        show_unstable: args.show_unstable,
    });
    let mut exit = ExitCode::SUCCESS;

    for clip in &args.clips {
        if let Some(reference) = &clip.reference {
            println!("── clip {}: (reference: {reference})", clip.path.display());
        } else {
            println!("── clip {}", clip.path.display());
        }
        let source = match open_clip(&clip.path) {
            Ok(s) => s.realtime(args.realtime),
            Err(e) => {
                eprintln!("✗ {e}");
                exit = ExitCode::FAILURE;
                continue;
            }
        };
        let config = SessionConfig {
            language: args.language.clone(),
            keywords: args.vocabulary.clone(),
            ..Default::default()
        };
        let outcome = match mode {
            myna_core::StreamingMode::Batch => {
                run_dictation(&backend, config, source, &mut batch_sink).await
            }
            myna_core::StreamingMode::Streaming => {
                run_dictation(&backend, config, source, &mut streaming_sink).await
            }
        };
        match outcome {
            Ok(SessionOutcome::Completed { .. }) => {} // StdoutSink already printed it
            Ok(SessionOutcome::Aborted) => println!("  (aborted)"),
            Ok(SessionOutcome::Failed { code, failure }) => {
                eprintln!("✗ {} [{code}]\n  {}", failure.headline, failure.detail);
                exit = ExitCode::FAILURE;
            }
            Err(e) => {
                eprintln!("✗ {}\n  could not open session: {e}", e.headline());
                exit = ExitCode::FAILURE;
            }
        }
    }

    exit
}

/// Interactive push-to-talk mic mode: press Enter to speak, Enter to stop, Ctrl-D to quit.
async fn dictate_mic<B: BackendClient>(backend: B, args: &Args) -> ExitCode {
    let mut trigger = StdinTrigger::new();

    println!(
        "dictating to {} — press Enter to speak, Enter again to stop, Ctrl-D to quit",
        args.socket.display()
    );

    loop {
        // Idle: wait for a Press (skip stray releases; EOF quits).
        let pressed = loop {
            match trigger.next_edge().await {
                Some(TriggerEdge::Press) => break true,
                Some(TriggerEdge::Release) => {}
                None => break false,
            }
        };
        if !pressed {
            break;
        }

        let mut builder = CaptureSource::builder(AudioFormat::default());
        if let Some(node) = &args.target {
            builder = builder.target(node.clone());
        }
        let source = builder.backend(Box::new(PipeWireBackend::new())).build();
        println!("── mic: capturing (Enter to stop)");
        let mic_stats = source.stats();
        let stop = source.stop_handle();
        let config = SessionConfig {
            language: args.language.clone(),
            keywords: args.vocabulary.clone(),
            ..Default::default()
        };

        // Start the VU meter: runs as a background task, writes \r bars,
        // and clears the line when the stats sender drops (session ends).
        let meter = tokio::spawn(render_meter(mic_stats.clone()));
        let mut sink = UnstableFilter {
            inner: MicMeterSink(StdoutSink),
            show_unstable: args.show_unstable,
        };

        // Run the utterance while watching for a Release edge (graceful early
        // stop → end-of-audio → finalize).
        let fut = run_dictation(&backend, config, source, &mut sink);
        tokio::pin!(fut);
        let mut quit = false;
        let outcome = loop {
            tokio::select! {
                result = &mut fut => break result,
                edge = trigger.next_edge() => match edge {
                    Some(TriggerEdge::Release) => stop.stop(),
                    Some(TriggerEdge::Press) => {} // ignore an extra press
                    None => { stop.stop(); quit = true; }
                }
            }
        };

        // Stop the meter and ensure the line is clear before any outcome text.
        meter.abort();
        drop(meter.await);
        print!("\r\x1b[2K");
        if let Err(err) = std::io::stdout().flush() {
            myna_core::dbg_log!("cli", "stdout flush failed: {err}");
        }

        match outcome {
            Ok(SessionOutcome::Completed { .. }) => {} // StdoutSink already printed it
            Ok(SessionOutcome::Aborted) => println!("  (aborted)"),
            Ok(SessionOutcome::Failed { code, failure }) if code == "capture_failed" => {
                eprintln!("✗ {}\n  {}", failure.headline, failure.detail);
                eprintln!(
                    "  (no mic? check `wpctl status` lists an Audio Source, or pass --target <node.name>)"
                );
            }
            Ok(SessionOutcome::Failed { code, failure }) => {
                eprintln!("✗ {} [{code}]\n  {}", failure.headline, failure.detail);
            }
            Err(e) => eprintln!("✗ {}\n  could not open session: {e}", e.headline()),
        }

        // The T51 acceptance readout: how much the mic captured.
        let s = *mic_stats.borrow();
        println!("  (mic: captured {:.1?})", s.captured);
        // Near-silent capture (~-40 dBFS peak) over a non-trivial window is
        // almost always a muted input or the wrong node, not a quiet
        // talker — flag it so an empty transcript isn't a mystery.
        if s.captured > Duration::from_millis(500) && s.session_peak < 0.01 {
            println!(
                "  ⚠ input was near-silent (peak {:.4}) — is the mic muted or the wrong device? check `wpctl status` / try --target <node.name>",
                s.session_peak
            );
        }

        if quit {
            break;
        }
    }

    println!("bye");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_orchestrator::AudioSource as _;

    #[test]
    fn a_clip_is_converted_to_the_backend_format() {
        let (rate, channels, frames) = (48_000u32, 2u16, 4_800u32);
        let data_len = frames * u32::from(channels) * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        wav.extend_from_slice(&(channels * 2).to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(wav.len() + usize::try_from(data_len).unwrap(), 0);
        let path = std::env::temp_dir().join(format!("myna-clip-{}.wav", std::process::id()));
        std::fs::write(&path, wav).unwrap();

        let source = open_clip(&path);
        drop(std::fs::remove_file(&path));
        let source = source.unwrap();
        assert_eq!(source.format(), AudioFormat::default());
        assert_eq!(source.pcm().len(), 1_600 * 2, "0.1 s at 16 kHz mono S16");
    }

    #[test]
    fn a_missing_clip_is_named() {
        let err = open_clip(std::path::Path::new("/nonexistent/clip.wav"))
            .err()
            .unwrap();
        assert!(
            err.starts_with("cannot open /nonexistent/clip.wav: "),
            "{err}"
        );
    }

    fn parse(flags: &[&str]) -> Result<Args, String> {
        let fixed = ["--socket", "/s", "--clip", "c.wav", "--mode", "batch"];
        parse_args(fixed.iter().chain(flags).map(ToString::to_string))
    }

    #[tokio::test]
    async fn the_clip_mode_names_where_it_came_from() {
        use myna_core::StreamingMode::{Batch, Streaming};
        let absent = std::path::Path::new("/nonexistent/backend.sock");
        let (mode, reason) = clip_mode(Some(Batch), || Some(Streaming), absent).await;
        assert_eq!(
            (mode, reason.as_str()),
            (Batch, "streaming-mode Batch, from --mode")
        );
        let (mode, reason) = clip_mode(None, || Some(Batch), absent).await;
        assert_eq!(
            (mode, reason.as_str()),
            (Batch, "streaming-mode Batch, set by the user")
        );
        let (_, reason) = clip_mode(None, || None, absent).await;
        assert_eq!(reason, myna_core::effective_mode(None, None).to_string());
    }

    #[test]
    fn clips_are_sent_flat_out_unless_realtime_is_asked_for() {
        assert!(!parse(&[]).unwrap().realtime);
        assert!(parse(&["--realtime"]).unwrap().realtime);
    }

    #[test]
    fn a_failed_search_names_the_directory() {
        let dir = PathBuf::from("/nonexistent/share");
        let err = resolve_socket(&BackendSocket::Search(dir)).unwrap_err();
        let (headline, detail) = err.split_once('\n').expect("two lines");
        assert_eq!(headline, "Model not connected");
        assert!(
            detail == "/nonexistent/share: no model is connected",
            "{err}"
        );
    }

    #[test]
    fn settings_store_path_matches_keyfile_and_snap_env_rules() {
        let env = |pairs: &[(&str, &str)]| {
            let map: std::collections::HashMap<String, std::ffi::OsString> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), std::ffi::OsString::from(v)))
                .collect();
            move |k: &str| map.get(k).cloned()
        };

        assert_eq!(
            settings_store_path_from(env(&[
                ("GSETTINGS_BACKEND", "keyfile"),
                ("XDG_CONFIG_HOME", "/custom/cfg"),
                ("HOME", "/home/ada"),
            ])),
            Some(PathBuf::from("/custom/cfg/glib-2.0/settings/keyfile"))
        );
        assert_eq!(
            settings_store_path_from(env(&[
                ("GSETTINGS_BACKEND", "keyfile"),
                ("XDG_CONFIG_HOME", "relative/cfg"),
                ("HOME", "/home/ada"),
            ])),
            Some(PathBuf::from("/home/ada/.config/glib-2.0/settings/keyfile"))
        );
        assert_eq!(
            settings_store_path_from(env(&[
                ("SNAP_USER_COMMON", "/snap/common"),
                ("HOME", "/home/ada"),
            ])),
            Some(PathBuf::from(
                "/snap/common/.config/glib-2.0/settings/keyfile"
            ))
        );
        assert_eq!(
            settings_store_path_from(env(&[("HOME", "/home/ada")])),
            Some(PathBuf::from(
                "/home/ada/snap/myna/common/.config/glib-2.0/settings/keyfile"
            ))
        );
        assert_eq!(settings_store_path_from(env(&[])), None);
    }

    #[test]
    fn keyfile_streaming_mode_parses_gvariant_strings_in_dictation_group() {
        use myna_core::StreamingMode::{Batch, Streaming};

        let single = "\
# comment
[other/group]
streaming-mode='batch'

[com/canonical/myna/dictation]
language='en'
streaming-mode='streaming'
";
        assert_eq!(parse_keyfile_streaming_mode(single), Some(Streaming));

        let double = "[com/canonical/myna/dictation]\nstreaming-mode = \"batch\"\n";
        assert_eq!(parse_keyfile_streaming_mode(double), Some(Batch));

        let unknown = "[com/canonical/myna/dictation]\nstreaming-mode='auto'\n";
        assert_eq!(parse_keyfile_streaming_mode(unknown), None);

        let missing = "[com/canonical/myna/dictation]\nlanguage='fr'\n";
        assert_eq!(parse_keyfile_streaming_mode(missing), None);

        let wrong_group = "[com/canonical/myna/other]\nstreaming-mode='batch'\n";
        assert_eq!(parse_keyfile_streaming_mode(wrong_group), None);
    }
}
