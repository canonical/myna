#!/bin/bash
# Stage the SenseVoice-Small ONNX weights into components/ so `snapcraft pack`
# ships them as the model component. Revision and file checksums are pinned in
# the model registry (server/src/myna/models/data/speech.json).
#
#   ./dev/download-models.sh
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
"$snap_dir/../dev/myna-models" install --link --dest "$snap_dir/components" model-sensevoice-onnx
