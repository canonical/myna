# Preface

Read when changing microphone capture, audio buffering, device selection, format negotiation, or capture telemetry.

Read the top-level `.kb/agents.md` file before continuing below.


# Architecture

The client owns capture and exposes PCM through `myna_core::AudioSource`, implemented in `myna-audio` with native PipeWire behind `CaptureBackend`.

Capture starts on activation before the backend is ready. A bounded in-memory ring retains unread PCM and drains it once forwarding resumes; sustained overload surfaces as `CaptureError::Overloaded` after buffered audio drains (old speech is never silently dropped).

`CaptureBackend::start` is non-blocking: every eventual outcome reaches the consumer via `Producer::finish` (a dropped `Producer` faults the stream). `AudioSource::health()` exposes a latest-value `CaptureHealth` stream (`Opening`, `Capturing`, `Faulted(CaptureError)`, `Ended`) independently of PCM draining, so open failures, device faults, and overloads surface immediately even before backend readiness.

## Realtime PipeWire loop and loss detection

The PipeWire backend connects with `RT_PROCESS` so `process` runs on PipeWire's data thread doing strictly realtime-safe work: copy/downmix whole buffers into a preallocated lock-free SPSC ring (`rtrb`, 2 s of negotiated format) and latch losses in atomics (no alloc, lock, log, or loop-thread state; enforced by `Send` and a dedicated listener). The capture loop thread handles stream state changes and a 20 ms drain/supervision timer.

Startup and streaming are bounded by `Supervisor`: daemon core-sync within 3 s, first non-empty buffer within 3 s of connecting, and a rolling 3 s delivery deadline once capturing (any non-empty buffer, including digital silence, resets it; not VAD). Exceeding any bound faults `CaptureError::DeviceUnavailable`. Stopping before `Paused`/`Streaming` faults the same way; stopping after that with no audio is a clean empty capture.

Two losses can fault `CaptureError::Backend` (after draining buffered audio):

- **Xruns (data-thread clock vs frames)** - Compares `pw_time` ticks against delivered frames. Because delivery and clock can run one graph cycle out of phase, the account may lead by one cycle; a deficit >20 ms becomes a fault only if not repaid within the next 200 ms of audio (or at teardown if still unpaid past one cycle + 20 ms). The account resets on stream state change, clock-rate change, or quantum change (detected as two consecutive deliveries >=25% longer/shorter than prior). A confirmed deficit under 500 ms is a gap, not a fault, while the gaps of one capture add up to under 1 s: the data thread notes it, the account starts over, capture goes on and the loop thread logs `capture: audio gap` (at teardown a smaller unpaid deficit is no fault either). A busy machine drops a cycle or a few, notably while the backend loads its model beside capture (15 to 20 s on a CI guest, 96 ms seen on a laptop), and a cold first press used to end in `Some audio lost` before the state ever read `recording`. A longer gap, or more of them, still faults.
- **Ring overflow** - Loop thread starved >2 s (including a consumer holding an `AudioStats` borrow). Teardown disconnects the stream before draining the ring once and finishing the producer.

Realtime priority is external: `module-rt` tries `RLIMIT_RTPRIO`, then the realtime portal, then rtkit (capped at 15 processes/user, priority 20; browsers can exhaust it, leaving `SCHED_OTHER` silently). The snap stages `module-rt` via a `client.conf` drop-in; since systemd user services have `RLIMIT_RTPRIO=0`, confined capture gets `SCHED_FIFO` 20 when rtkit has room, else `SCHED_OTHER`. Even under `SCHED_OTHER`, `RT_PROCESS` cuts oversubscribed loss substantially at low quanta (64/256).

## Format, devices, measurement, and captions

The session controller picks a backend-advertised format; capture produces it directly (including downmix/resample). Input devices are identified by stable PipeWire `node.name`. Audio DSP belongs in the PipeWire graph, not `myna-audio`. The only filter is on measurement: the voice tap runs an 80 Hz high-pass (`voice::HighPass`, matching `streaming/highpass.py`) so DC offset does not read as endless speech (#64); delivered PCM is untouched. DC offset telemetry uses the median of chunk means to ignore open thumps.

Enabled captions graphs (`enabled-caption-graphs`) are the only long-lived capture: `myna_desktop::captions` taps an application (`TargetKind::App`: one capture stream per output stream of that `application.name`, summed by `native::Mixer`) as role `Accessibility`, node `myna-captions`, rotating sessions every 10 minutes. `AudioNodes`, the registry watch that tells captions and Settings what plays, lives as long as its process and must outlive the PipeWire daemon: on a lost connection it publishes an empty list and reconnects with backoff. Microphones are never captured for captions (no always-on indicator policy yet). Confined snap app-capture is not yet measured in gated tests (which run unconfined).

## Public API of `myna-audio`

No GTK, D-Bus or snap knowledge, so the daemon, Settings and the CLI compose it alike: capture (`CaptureSource` over `PipeWireBackend`, `CaptureSpec`, `Target`), the device and application-stream catalogue (`InputDevices`, `AudioNodes`, `resolve`), measurement (`AudioStats`), one-shot playback (`playback::play`), file decoding (`media`) and the session cues (`cues`, feature `cues`; the daemon enables it, Settings and capture-only consumers do not carry the Ogg assets).

`media::Decoder::open(uri)` runs `gst-launch-1.0` for the sound of a file, never a video's pictures, and yields 16 kHz mono S16LE as it is read (`Read`, or `take_pipe` for an event loop); dropping it kills the decode. `media::probe_duration` and `media::file_uri` complete it. Settings' Transcribe and the CLI stream a file through the same pipeline; only the I/O around it differs (a GIO feed there, a plain read here). Decoding keeps no copy: PCM goes from the pipe to the caller, nothing is written, and the tools' stderr is dropped. `tests/media.rs` decodes a generated WAV (gate `MYNA_GST_TESTS=1`).

# Important

- Never persist audio or log audio/transcript content by default. The one place audio is kept is the record of past dictations, and only while the user keeps it (`processing-history`): `myna_desktop::tape` tees the press's microphone PCM in memory (capped at 30 minutes), and the pipeline writes it as a mode-600 WAV in `history-audio/` beside `history.jsonl` when it records the dictation, expiring and clearing it with its line. File transcriptions are never taped, and captions only while the person has Save Audio on (Captions tab, For Developers; `captions-save-audio`): `captions_audio::Recorded` writes exactly the PCM each session sends, a WAV per session, to the folder they chose, on a thread of its own.
- Keep buffering bounded, in memory, and scoped to one capture session.
- Surface capture faults; never turn overflow or unsupported formats into silent loss.
- `stop()` means graceful drain and end; dropping the source is cancellation.
- Telemetry exposes levels, duration, clipping, counters, VAD marks (`myna-audio/src/voice.rs`, adaptive VAD), and blind speech-band SNR (`myna-audio/src/snr.rs`, WADA-SNR >150 Hz ignoring digital silence), never samples. `last_voice` is energy alone and never loses quiet speech; `last_speech` is voice whose loudness also moves at syllable rate (2-8 Hz, `VoiceTracker::modulated`), which steady noise and breath under a slow swell lack. Only the lone-word gate reads it (`unvoiced`). It was measured on FLEURS in seven languages; a word shorter than 0.4 s of continuous voice is too short to judge. Capture reports measurements; consumers classify (absolute dBFS fails on AGC headsets like AirPods HFP, whereas SNR is gain-invariant).
- Any format request naming a channel count must also set channel positions (`native::channel_positions`), except explicit channel selection which mixes by index. Without `SPA_FORMAT_AUDIO_position`, `AudioInfoRaw` stays `UNPOSITIONED` and channelmix copies channel `n -> n`, silently dropping the right channel on stereo-to-mono. `tests/pipewire_hw.rs` feeds distinct per-channel tones to pin this.
- Capture never gates, trims, or delays audio on voice activity; silence auto-stop is a desktop session policy (`client/.kb/desktop-integration.md`).
