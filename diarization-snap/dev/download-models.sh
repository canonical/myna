#!/bin/bash
# Stage the Nemotron 3 Diarization int8 graph into components/ so `snapcraft
# pack` ships it as the model component, with its notice beside it. The pin
# lives in the model registry (server/src/myna/models/data/).
#
#   ./dev/download-models.sh
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
component="model-nemotron-3-diarization-int8"

"$snap_dir/../dev/myna-models" install --link --dest "$snap_dir/components" "$component"
cp "$snap_dir/NOTICE" "$snap_dir/components/$component/NOTICE"
