#!/bin/bash
# dev-locales.sh <dir> - compile client/myna-config/po/*.po into
# <dir>/<lang>/LC_MESSAGES/myna-config.mo, the layout a tree build reads
# when MYNA_CONFIG_LOCALEDIR=<dir>. A tree build finds no installed
# catalogs, so without this it shows English in every locale. Languages with
# no .po stay English, which is the state to expect.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dir=${1:?usage: dev-locales.sh <dir>}
for po in "$REPO_ROOT"/client/myna-config/po/*.po; do
    lang=$(basename "$po" .po)
    mkdir -p "$dir/$lang/LC_MESSAGES"
    msgfmt -o "$dir/$lang/LC_MESSAGES/myna-config.mo" "$po"
done
