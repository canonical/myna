#!/bin/bash
# The AMD NPU suite of the Testflinger nightly, run as root from a checkout on
# an XDNA2 machine after npu-prepare.sh and a reboot: the FLEURS smoke tier
# through myna-whisper's amd-npu engine from latest/edge/main, gated per
# language. A named engine that will not select fails the sweep, so a CPU
# fallback cannot pass. Results land in out/.
set -eux
HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
lab_setup
# The prepare step names the HWE kernel (amdxdna, firmware 1.1) the default.
case $(uname -r) in
*-generic) ;;
*)
    echo "booted $(uname -r), not the HWE kernel npu-prepare.sh installed" >&2
    cat /proc/cmdline
    exit 1
    ;;
esac
cat /sys/class/accel/accel0/device/fw_version

snap set system experimental.user-daemons=true
lab_bench
$BENCH run --config "$HERE/npu.yaml"
$BENCH summarize --in npu.jsonl --no-ci --by-category --gate "$HERE/npu-ceilings.yaml" || gate=$?

# The journal and daemon.log are most wanted when the gate is red.
lab_denials
exit "${gate:-0}"
