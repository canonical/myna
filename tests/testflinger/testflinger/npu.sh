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

# Opt-in tier for the vocabulary work, after the gate. A tier that breaks fails
# the run, but only after the journal below is collected.
# What each clip was heard as is printed, since a recall figure hides which.
heard() {
    python3 -I - "$1" <<'PY'
import json, sys
rows = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
rows = [r for r in rows if r.get("clip") and not r.get("cold")]
for r in rows:
    if r.get("kw_missed") or r.get("kw_false"):
        print(f"{r['clip']}: heard {r['transcript']!r} missed {r['kw_missed']} false {r['kw_false']}")
print(f"clips {len(rows)}, keywords recalled {sum(r['kw_recalled'] for r in rows)}"
      f" of {sum(r['kw_in_reference'] for r in rows)},"
      f" false hits {sum(r['kw_false_hits'] for r in rows)} of {sum(r['kw_absent'] for r in rows)}")
PY
}
if [ "${MYNA_NPU_KEYWORDS:-}" = 1 ]; then
    apt-get install -y -q ffmpeg
    $BENCH download-corpus --select keywords --out "$HERE/out/keywords" --cache "$HERE/out/librispeech"
    # The download is long enough for the image to put powersave back.
    lab_governor
    { $BENCH run --config "$HERE/npu-keywords.yaml" &&
        $BENCH summarize --in npu-keywords.jsonl --no-ci --by-category &&
        heard npu-keywords.jsonl; } || gate=$?
fi
# The journal and daemon.log are most wanted when a tier is red.
lab_denials
exit "${gate:-0}"
