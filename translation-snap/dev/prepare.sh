#!/bin/bash
# Stage what translation-snap/snap/snapcraft.yaml builds from: the Rust
# workspace (craft-parts local sources must live inside the project
# directory), the version and the model manifests the pair table describes. Run from anywhere.
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
repo_root="$(dirname "$snap_dir")"
"$repo_root/dev/gen-translation-models.py"
"$repo_root/dev/stage-licenses.sh" "$snap_dir"
"$repo_root/dev/stage-version.sh" "$snap_dir" client translation-snap

rsync -a --delete --exclude target "$repo_root/client/" "$snap_dir/client/"
echo "staged client/ into $snap_dir"
