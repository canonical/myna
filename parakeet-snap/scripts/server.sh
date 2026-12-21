#!/bin/bash
#
# Start the parakeet engine, with or without a model.
#
# The weights ship as a snap component, so a fresh install has no model. That
# is a normal state, not a start-up task: the server must start anyway to
# serve the session contract and the model-management RPC, and the component
# is installed only when the user asks for it from Myna Settings. Nothing here
# runs `snapctl install`; the old first-start install (and the install-hook
# install before it) is gone.
#
# `modelctl run` cannot be used for this: it waits for the active model's
# components and loads the engine environment from the model manifest, so a
# fresh install with no model never reaches the RPC. The install hook (or a
# later `use-engine`) records the active engine in modelctl's cache; read that
# and run the engine script directly. The engine scripts default MODEL_DIR to
# the component path, so myna-server starts with a model path that does not
# exist yet; a session reports the model as not installed, and a later
# session loads it once the component is installed.

set -euo pipefail

mkdir -p "$SNAP_COMMON/share/provider"

engine="$(snapctl get cache.active-engine 2>/dev/null || true)"
case "$engine" in
    cpu|nvidia-gpu) ;;
    *) engine=cpu ;;
esac

# The GPU engine needs the gpu-nvidia runtime component to import the CUDA
# runtime. With no component yet (a fresh install, before the user asks for
# anything), stay on the CPU engine: it is part of the base snap and can
# serve the RPC while the user decides what to install.
if [ "$engine" = nvidia-gpu ] && [ ! -d "$SNAP_COMPONENTS/gpu-nvidia" ]; then
    engine=cpu
fi

exec "$SNAP/engines/$engine/server"
