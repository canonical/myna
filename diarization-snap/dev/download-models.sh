#!/bin/bash
# Stage the Nemotron 3 Diarization int8 graph into components/ so `snapcraft
# pack` ships it as the model component, with its notice beside it.
#
#   ./dev/download-models.sh
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
component="model-nemotron-3-diarization-int8"
file=nemotron3_diar_v3_int8.onnx
revision=1ab002917be5e518f0d44124a0911dab77441778
pin=62936c5aa9d7175d707bffd75fe010bf9c79d86e9cb0abcfbca361b66b74873d
url="https://huggingface.co/jparedesDS/nemotron-3-diarization-onnx/resolve/$revision/$file"

cache="${XDG_CACHE_HOME:-$HOME/.cache}/myna/models/nemotron-3-diarization-$revision"
model="$cache/$file"
pinned() { [ "$(sha256sum "$model" 2>/dev/null | cut -d' ' -f1)" = "$pin" ]; }
if ! pinned; then
    mkdir -p "$cache"
    curl --fail --silent --show-error --location --retry 5 --output "$model.part" "$url"
    mv "$model.part" "$model"
    pinned || { echo "error: $model is not the pinned sha256" >&2; exit 1; }
fi
dest="$snap_dir/components/$component"
rm -rf "$dest"
mkdir -p "$dest"
cp "$model" "$dest/$file"
cp "$snap_dir/NOTICE" "$dest/NOTICE"
echo "staged $component"
