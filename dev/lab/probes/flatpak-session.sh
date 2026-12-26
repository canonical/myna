#!/bin/sh
# The Flatpak's command while it is a spike: the speech provider and the
# daemon in one sandbox, as the units start them natively (one process per
# unit there; the real app gets D-Bus activation for the daemon and the
# provider from a socket-activated helper, see .kb/packaging-flatpak.md).
set -eu
# The provider's socket stays in the app's private runtime directory, so the
# `myna/` directory the sandbox shares with the host's fcitx5 addon holds the
# addon's socket and nothing else.
export MYNA_PROVIDER_DIRS=$XDG_RUNTIME_DIR/app/com.canonical.Myna/providers
dir=$MYNA_PROVIDER_DIRS/myna-parakeet
mkdir -p "$dir"
MYNA_MODELS=$XDG_DATA_HOME/myna/models /app/lib/myna/parakeet/bin/python -m myna.server \
    --adapter parakeet --model "$XDG_DATA_HOME/myna/models/parakeet-tdt-0.6b-v3-int8" \
    --socket "$dir/speech.sock" --share-provider --provider-id myna-parakeet &
exec myna-desktop
