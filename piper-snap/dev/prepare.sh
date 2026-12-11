#!/bin/bash
# Stage what piper-snap/snap/snapcraft.yaml builds from: the Rust workspace
# (craft-parts local sources must live inside the project directory), ONNX
# Runtime, the version and the voice components. Run from anywhere.
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
repo_root="$(dirname "$snap_dir")"
"$repo_root/dev/stage-licenses.sh" "$snap_dir"
"$repo_root/dev/stage-version.sh" "$snap_dir" client piper-snap

rsync -a --delete --exclude target "$repo_root/client/" "$snap_dir/client/"

"$repo_root/dev/stage-onnxruntime.sh" "$snap_dir"
"$snap_dir/dev/download-models.sh"
echo "staged client/ into $snap_dir"
