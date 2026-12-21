#!/bin/bash
# Fetch Whisper weights into components/ so `snapcraft pack` can ship them as
# snap model components (see snapcraft.yaml `model-components` part and
# components/).
#
# Weights are CTranslate2 conversions of OpenAI Whisper (MIT), plus
# FastFlowLM's NPU conversion of large-v3-turbo (MIT) for the amd-npu engine,
# redistributable as components. Their revisions and file checksums are pinned
# in the model registry (server/src/myna/models/data/speech.json), which
# moves with the snap version. Output dirs are gitignored; run this before
# packing.
#
#   ./dev/download-models.sh                          # every model this arch serves
#   ./dev/download-models.sh small                    # just one
#   MYNA_MODEL_SRC=~/path/to/models ./dev/download-models.sh small  # reuse a
#       # local copy: any directory holding the pinned files is hardlinked
#       # into the cache, whatever its layout (no download)
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
models="$snap_dir/../dev/myna-models"
dest="$snap_dir/components"

if [ -n "${MYNA_MODEL_SRC:-}" ]; then
    "$models" adopt "$MYNA_MODEL_SRC"
fi

if [ "$#" -gt 0 ]; then
    ids=()
    for name in "$@"; do
        case "$name" in
        large-v3-turbo-npu) ids+=("model-$name") ;;
        *) ids+=("model-$name-ct2") ;;
        esac
    done
else
    read -r -a ids <<<"$("$models" list --snap whisper --arch "$(dpkg --print-architecture)" --ids | tr '\n' ' ')"
fi

"$models" install --link --dest "$dest" "${ids[@]}"
echo "done. components ready under $dest/"
