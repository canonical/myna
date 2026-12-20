#!/bin/bash
# Stage the Piper voices into components/ so `snapcraft pack` ships each as
# its own component, with its model card and the notices beside it. Every
# file is pinned by sha256 in client/myna-piper/data/voices.sha256.
#
#   ./dev/download-models.sh
#
# Add a voice only when its model card names a licence that allows
# redistribution, and its training did not start from a voice whose licence
# does not (the lessac voices and their finetunes are out). Record it in
# ../NOTICE.
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
revision=b955d4c0b44d917ff51af8cd5710545f874ccc54
base="https://huggingface.co/rhasspy/piper-voices/resolve/$revision"
cache="${XDG_CACHE_HOME:-$HOME/.cache}/myna/models/piper-voices-$revision"

# component  directory in the repository
voices=(
    "voice-en-us-ljspeech en/en_US/ljspeech/medium en_US-ljspeech-medium"
    "voice-en-us-norman en/en_US/norman/medium en_US-norman-medium"
    "voice-es-es-davefx es/es_ES/davefx/medium es_ES-davefx-medium"
    "voice-de-de-thorsten de/de_DE/thorsten/medium de_DE-thorsten-medium"
    "voice-fr-fr-siwis fr/fr_FR/siwis/medium fr_FR-siwis-medium"
    "voice-it-it-paola it/it_IT/paola/medium it_IT-paola-medium"
    "voice-pt-br-cadu pt/pt_BR/cadu/medium pt_BR-cadu-medium"
    "voice-ru-ru-denis ru/ru_RU/denis/medium ru_RU-denis-medium"
)

fetch() { # name url
    local pin
    pin=$(awk -v name="$1" '$2 == name {print $1}' "$snap_dir/../client/myna-piper/data/voices.sha256")
    [ -n "$pin" ] || { echo "error: $1 is not pinned" >&2; exit 1; }
    pinned() { [ "$(sha256sum "$cache/$1" 2>/dev/null | cut -d' ' -f1)" = "$pin" ]; }
    if ! pinned "$1"; then
        mkdir -p "$cache"
        curl --fail --silent --show-error --location --retry 5 --output "$cache/$1.part" "$2"
        mv "$cache/$1.part" "$cache/$1"
        pinned "$1" || { echo "error: $cache/$1 is not the pinned sha256" >&2; exit 1; }
    fi
}

rm -rf "$snap_dir/components"
for voice in "${voices[@]}"; do
    read -r component path id <<<"$voice"
    dest="$snap_dir/components/$component"
    mkdir -p "$dest"
    for file in "$id.onnx" "$id.onnx.json"; do
        fetch "$file" "$base/$path/$file"
        cp "$cache/$file" "$dest/$file"
    done
    fetch "$id.MODEL_CARD" "$base/$path/MODEL_CARD"
    cp "$cache/$id.MODEL_CARD" "$dest/MODEL_CARD"
    cp "$snap_dir/NOTICE" "$dest/NOTICE"
    echo "staged $component"
done
