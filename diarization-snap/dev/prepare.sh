#!/bin/bash
# Stage what diarization-snap/snap/snapcraft.yaml builds from besides its
# sources: licenses, the version, ONNX Runtime and the model component.
# Run from anywhere.
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
repo_root="$(dirname "$snap_dir")"
"$repo_root/dev/stage-licenses.sh" "$snap_dir"
"$repo_root/dev/stage-version.sh" "$snap_dir" diarization-snap
"$repo_root/dev/stage-onnxruntime.sh" "$snap_dir"
cp "$repo_root/client/rust-toolchain.toml" "$snap_dir/"
"$snap_dir/dev/download-models.sh"
