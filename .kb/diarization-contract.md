# Preface

The `myna-diarization-v1` wire contract between the client and a diarization provider: discovery, transport, session lifecycle and the privacy invariant. Read before changing `client/myna-diarization`, the provider client or `diarization-snap/`.

Read the top-level `.kb/agents.md` file before continuing below.


# Architecture

A diarization provider is an audio annotator (a strictly confined snap, or a systemd user unit natively) that
receives the same 16 kHz mono S16LE PCM audio as the speech model over a
Unix domain socket and returns timestamped speaker turns. Text steps never
see audio; the diarization provider never sees text.

## Discovery

The provider shares its socket directory over the `inference-provider`
content interface (`myna:backend` <-> `myna-diarization:provider`) and
writes `provider.env` beside the socket (natively, `myna-diarization.socket`
publishes it under `$XDG_RUNTIME_DIR/myna/providers/myna-diarization/`):

```sh
PROVIDER_ID=myna-diarization
ROLE=diarization
UNIX_SOCKET=diarization.sock
PROTOCOL=myna-diarization-v1
```

Under a snap it adds `SNAP_NAME` and `SNAP_INSTANCE_NAME`. `--provider-id`
sets the id outside a snap.

During development or testing, `MYNA_DIARIZATION_SOCKET` overrides
discovery.

## Transport

WebSocket over Unix domain socket (`ws+unix`).

- JSON text frames carry control messages and speaker-turn outputs.
- Raw binary frames carry little-endian 16-bit signed mono PCM at
  16 000 Hz (`audio/pcm`, 2 bytes per sample).

## Capabilities Probe

Client sends:

```json
{"type": "capabilities"}
```

Server replies and keeps the connection open (or client closes):

```json
{
  "type": "capabilities",
  "protocol": "myna-diarization-v1",
  "model": "nemotron-3-diarization-int8",
  "modes": ["offline", "live"],
  "sample_rate_hz": 16000,
  "max_speakers": 8
}
```

## Session Lifecycle

1. **Start** (client -> server):

```json
{"type": "session.start", "mode": "offline", "sample_rate_hz": 16000}
```

`mode` is `"offline"` (highest accuracy, runs over full recording on commit;
used for file transcription) or `"live"` (1.04 s streaming step latency;
used for live captions).

2. **Ready** (server -> client):

```json
{"type": "session.ready", "protocol": "myna-diarization-v1", "mode": "offline"}
```

3. **Audio** (client -> server):

Zero or more WebSocket binary frames containing S16LE 16 kHz mono PCM.

- In `live` mode, the provider feeds each 80 ms frame (1 280 samples) into
  Sortformer's streaming state and emits incremental `turns` frames as
  windows complete. Turns split across a window boundary for the same
  speaker are merged before emission.
- In `offline` mode, the provider buffers PCM in memory until commit.

Incremental turns frame (server -> client, `live` mode):

```json
{
  "type": "turns",
  "turns": [
    {"start": 0.0, "end": 1.44, "speaker": 0},
    {"start": 1.52, "end": 2.80, "speaker": 1}
  ]
}
```

4. **Commit** (client -> server):

```json
{"type": "audio.commit"}
```

5. **Done** (server -> client):

```json
{
  "type": "done",
  "turns": [
    {"start": 0.0, "end": 1.44, "speaker": 0},
    {"start": 1.52, "end": 3.20, "speaker": 1}
  ]
}
```

In `offline` mode, `done.turns` holds the full recording's merged speaker
turns. In `live` mode, `done.turns` holds the final merged turns after
flushing the remaining audio buffer.

6. **Error** (server -> client, terminal):

```json
{"type": "error", "code": "unsupported_audio_format", "message": "..."}
```

## Privacy and State Invariant

- Speaker state (Sortformer caches, speaker embeddings, audio buffers)
  lives strictly in RAM for the duration of one session.
- At `audio.commit` completion or connection close, the provider resets
  its model state and drops all audio buffers immediately.
- No audio, speaker embedding, or voiceprint is ever written to disk.
- Every new session starts fresh with no memory of prior speakers.
