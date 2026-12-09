#!/bin/bash
# Repin the amd-npu-runtime component to a FastFlowLM checkout: FLM_COMMIT
# and the SDK release in pins.env, and every path flm.sha256 lists rehashed
# from the checkout.
#
#   ./pin.sh <FastFlowLM checkout>
#
# The SDK release is the one the checkout pins (hrx-integration/hrx-release.env).
#
# A path the checkout lacks stops the repin. A header the engine build needs
# and flm.sha256 lacks stops assemble.sh's build: add its path and repin.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
flm="$(realpath "$1")"
commit="$(git -C "$flm" rev-parse HEAD)"
# shellcheck source=/dev/null
. "$flm/hrx-integration/hrx-release.env"

manifest="$(mktemp)"
trap 'rm -f "$manifest"' EXIT
while read -r _ path; do
    if [ ! -f "$flm/$path" ]; then
        echo "error: $path is not in $flm at $commit" >&2
        exit 1
    fi
    (cd "$flm" && sha256sum "$path")
done <"$here/flm.sha256" >"$manifest"
cp "$manifest" "$here/flm.sha256"

sed -i -e "s/^FLM_COMMIT=.*/FLM_COMMIT=$commit/" \
    -e "s|^SDK_REPO=.*|SDK_REPO=$HRX_RELEASE_REPO|" \
    -e "s|^SDK_TAG=.*|SDK_TAG=$HRX_RELEASE_TAG|" \
    -e "s|^SDK_ASSET=.*|SDK_ASSET=$HRX_RELEASE_ASSET|" \
    -e "s/^SDK_SHA256=.*/SDK_SHA256=$HRX_RELEASE_SHA256/" "$here/pins.env"
echo "pinned FastFlowLM $commit and $HRX_RELEASE_TAG; update the comments in pins.env and NOTICE"
