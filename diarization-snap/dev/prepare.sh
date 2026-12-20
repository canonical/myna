#!/bin/bash
# Stage what diarization-snap/snap/snapcraft.yaml builds from: the Rust
# workspace (craft-parts local sources must live inside the project
# directory), licenses, the version, ONNX Runtime and the model component.
# Run from anywhere.
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
repo_root="$(dirname "$snap_dir")"
"$repo_root/dev/stage-licenses.sh" "$snap_dir"
"$repo_root/dev/stage-version.sh" "$snap_dir" client diarization-snap

rsync -a --delete --exclude target "$repo_root/client/" "$snap_dir/client/"

"$repo_root/dev/stage-onnxruntime.sh" "$snap_dir"
"$snap_dir/dev/download-models.sh"
echo "staged client/ into $snap_dir"
