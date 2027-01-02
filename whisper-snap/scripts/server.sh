#!/bin/bash

set -euo pipefail

# `status` reads the active engine from modelctl's cache; `engine` and
# `show-engine` re-score the hardware, which fails without hardware-observe -
# the state every sideload starts in.
status="$(modelctl status --format=json)"
engine="$(jq -r .engine <<<"$status")"

notice="$(jq -r '(.notices // [])[] | select(startswith("No model for"))' <<<"$status")"
if [ -n "$notice" ]; then
    echo "Not starting the $engine engine: $notice" >&2
    exit 0
fi

exec modelctl run -- "$SNAP/engines/$engine/server"
