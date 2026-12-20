#!/bin/bash
# Stage the model components into components/ for `snapcraft pack`: each
# pair's files from Mozilla's CDN, checked against the sha256 its manifest
# pins.
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
"$snap_dir/../dev/gen-translation-models.py"
exec "$snap_dir/../dev/stage-models.py" "$snap_dir"
