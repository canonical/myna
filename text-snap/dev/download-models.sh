#!/bin/bash
# Stage the model components into components/ for `snapcraft pack`.
#
# The tagger is Canonical's own fine-tune with no public home yet: its files
# are copied from the directory its training run staged (MYNA_TAGGER_EN_SRC),
# checked against the sha256 its manifest pins.
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
exec "$snap_dir/../dev/stage-models.py" "$snap_dir" \
    --from "model-disfluency-en=${MYNA_TAGGER_EN_SRC:-$HOME/myna-processing-graphs/artifacts/tagger/stage/myna-disfluency-en}"
