#!/bin/bash
# The accuracy half of the Testflinger nightly, run as root from a checkout on
# the lab machine, everything from latest/edge/main, which snaps.yml publishes
# from main each night: the adapter smoke through the Myna client, then the
# FLEURS smoke tier through each backend, gated per language. Results land in
# out/.
set -eux
HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
lab_setup

snap set system experimental.user-daemons=true
snap install --channel=latest/edge/main myna
snap install --channel=latest/edge/main myna-whisper+model-tiny
SNAP_UNDER_TEST=myna-whisper MODELCTL=myna-whisper.whisper MODEL=tiny \
    "$HERE/../spread/adapter-smoke/smoke.sh"

# The bench reinstalls every target itself; the smoke's server would
# otherwise sit resident through the sweep.
snap remove --purge myna-whisper

lab_bench
$BENCH run --config "$HERE/fleurs.yaml"
$BENCH summarize --in fleurs.jsonl --no-ci --by-category --gate "$HERE/ceilings.yaml" || gate=$?

# The journal and daemon.log are most wanted when the gate is red.
lab_denials
exit "${gate:-0}"
