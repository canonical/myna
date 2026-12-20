# myna-diarization

Strictly confined Nemotron 3 Diarization audio annotator serving the
`myna-diarization-v1` wire contract (see `.kb/diarization-contract.md`).

- Offline mode for file transcription (highest accuracy, ~0.019 RTF on CPU).
- Live 1.04 s streaming mode for live captions (Sortformer `low_latency`
  profile with window-edge turn merging).
- Speaker state lives strictly in RAM for one session and is dropped on
  commit or disconnect. No voiceprints are ever written to disk.

## Local run

```sh
cd client
ORT_DYLIB_PATH=/path/to/libonnxruntime.so \
  cargo run --release -p myna-diarization -- \
    --socket /tmp/myna-diarization.sock \
    --model /path/to/nemotron3_diar_v3_int8.onnx \
    --threads 2
```
