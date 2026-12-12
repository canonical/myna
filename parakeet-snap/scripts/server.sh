#!/bin/bash
#
# Start the parakeet engine.
#
# The weights ship as a snap component, so a fresh install has no model. That
# is a normal state, not a start-up task: the server must start anyway to
# serve the session contract and the model-management RPC, and the component
# is installed only when the user asks for it from Myna Settings. Nothing here
# runs `snapctl install`; the old first-start install (and the install-hook
# install before it) is gone.
#
# The engine scripts default MODEL_DIR to the component path, so the server
# starts with a model path that does not exist yet; a session reports the
# model as not installed until the RPC has installed it.

set -euo pipefail

mkdir -p "$SNAP_COMMON/share/provider"

# `status` reads the active engine from modelctl's cache; `engine` and
# `show-engine` re-score the hardware, which fails without hardware-observe -
# the state every sideload starts in.
engine="$(modelctl status --format=json | jq -r .engine)"
exec modelctl run -- "$SNAP/engines/$engine/server"
