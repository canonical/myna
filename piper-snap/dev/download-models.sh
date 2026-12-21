#!/bin/bash
# Stage the Piper voices into components/ so `snapcraft pack` ships each as
# its own component, with its model card and the notices beside it. Every
# file is pinned by sha256 in the model registry (server/src/myna/models/data/
# voice.json).
#
#   ./dev/download-models.sh
#
# Add a voice only when its model card names a licence that allows
# redistribution, and its training did not start from a voice whose licence
# does not (the lessac voices and their finetunes are out). Record it in
# ../NOTICE and the registry.
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
models="$snap_dir/../dev/myna-models"

rm -rf "$snap_dir/components"
for component in $("$models" list --snap piper --ids); do
    "$models" install --link --dest "$snap_dir/components" "$component"
    cp "$snap_dir/NOTICE" "$snap_dir/components/$component/NOTICE"
done
