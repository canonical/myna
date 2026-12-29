#!/bin/bash
# Stage the Parakeet weights into components/ so `snapcraft pack` can ship them
# as snap model components (see snapcraft.yaml `model-components` part): the
# int8 export for the cpu engine, and the fp32 export for nvidia-gpu.
#
#   ./dev/download-models.sh
#
# MYNA_COMPONENTS names the components to make (CI: a build that releases
# nothing leaves out the float export, a minute and a half of NeMo).
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
repo_root="$(dirname "$snap_dir")"
models="$repo_root/dev/myna-models"
# shellcheck source-path=SCRIPTDIR/../.. source=dev/model-pin.sh
. "$repo_root/dev/model-pin.sh"

# The int8 bundle is downloaded: its release and sha256 pins, and the files
# it ships, are in the model registry (server/src/myna/models/data/speech.json).
# A pin move re-installs; a file dropped from the bundle disappears with the
# old directory, but craft never removes from a part's stage/prime dirs, so
# run `snapcraft clean model-components` before packing after such a move.
"$models" install --link --dest "$snap_dir/components" model-parakeet-int8

# Then the encoder's weights go beside its graph, not inside it: ONNX Runtime
# maps the file rather than parsing a second private copy of 790 MB (the
# server's anonymous memory falls by about 380 MB, the output is unchanged).
# The script replaces the hard link, so the cache keeps the pinned bytes.
"$repo_root/dev/parakeet/externalize_encoder.py" "$snap_dir/components/model-parakeet-int8"

# The language detector rides in the snap itself, not in a component: Whisper
# base cut down to language identification and quantized to int8 ONNX, about
# 50 MB (myna.testbed.language_guard). It is made here from the pinned
# checkpoint, like the float exports below, and restaged when the pin moves.
detector_stamp="$("$repo_root/dev/language-detector/export_whisper_lid_onnx.py" --stamp)"
detector_cache="${XDG_CACHE_HOME:-$HOME/.cache}/myna/models/whisper-base-lid-onnx"
if ! pin_is_current "$detector_cache" "$detector_stamp"; then
    rm -rf "$detector_cache"
    "$repo_root/dev/language-detector/export_whisper_lid_onnx.py" "$detector_cache"
fi
rm -rf "$snap_dir/detector"
mkdir -p "$snap_dir/detector"
cp -a "$detector_cache/." "$snap_dir/detector/"

# The float exports are made here, from NVIDIA's checkpoint, rather than
# downloaded: the registry pins the checkpoint and records the stamp the
# exporter (dev/parakeet/export_parakeet_onnx.py) must match;
# test_model_pins.py holds the two together.
export_rev="$("$models" stamp model-parakeet-fp32)"
cache="${XDG_CACHE_HOME:-$HOME/.cache}/myna/models"

stage_float() {
    local precision=fp32
    local src="$cache/parakeet-tdt-0.6b-v3-$precision"
    local dst="$snap_dir/components/model-parakeet-$precision"

    if ! pin_is_current "$src" "$export_rev"; then
        # Needs NeMo and torch, in the script's own uv environment.
        "$repo_root/dev/parakeet/export_parakeet_onnx.py"
    fi
    if pin_is_current "$dst" "$export_rev"; then
        echo "model already present at $dst - skipping"
        return 0
    fi
    if ! pin_is_current "$src" "$export_rev"; then
        echo "error: $src is not the $export_rev export" >&2
        exit 1
    fi
    rm -rf "$dst"
    mkdir -p "$dst"
    for f in "$src"/*; do
        cp -al "$f" "$dst/" 2>/dev/null || cp -a "$f" "$dst/"
    done
    echo "component ready at $dst"
}

case " ${MYNA_COMPONENTS:-model-parakeet-fp32} " in
*" model-parakeet-fp32 "*) stage_float ;;
esac
