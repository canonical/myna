#!/bin/bash
# Does a busy background half widen the perf gate's noise on the measured half?
#
#   dev/split-proof.sh TREE BIN_DIR OUT [PAIRS]
#
# Alternates gate runs of the same tree A B A B ...: A with the background half
# idle, B with a cargo release build looping on it (dev/chug-split.sh), the gate
# itself on the measured half both times. dev/ab_report.py then says per metric
# whether the loaded runs separate from the idle ones beyond their own spread,
# and each side's spread is the noise band the gate would have with and
# without a neighbour. Run it holding the exclusive perf-gate lock, from the
# tree's server project. Every run starts inside the backup-free window
# (minute 15 to 40, `.kb`: coord README) and is cut at 14 minutes.
#   GATE_JOURNEYS  default streaming,batch,dictation-streaming
#   GATE_GUARD     the language guard model dir, default the nightly's
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
TREE=${1:?usage: split-proof.sh TREE BIN_DIR OUT [PAIRS]}
BIN=${2:?usage: split-proof.sh TREE BIN_DIR OUT [PAIRS]}
OUT=${3:?usage: split-proof.sh TREE BIN_DIR OUT [PAIRS]}
PAIRS=${4:-3}
JOURNEYS=${GATE_JOURNEYS:-streaming,batch,dictation-streaming}
GUARD=${GATE_GUARD:-$HOME/.cache/myna/models/whisper-base-lid-onnx-onnx3}
mkdir -p "$OUT"
LOAD_PID=

stop_load() {
    # The loop started its own session: its group is its pid, and nothing else is in it.
    [ -z "$LOAD_PID" ] || kill -TERM -- "-$LOAD_PID" 2>/dev/null || true
    LOAD_PID=
}
trap stop_load EXIT

start_load() {
    # A cold release build of the daemon, again and again: CPU, memory and disk.
    # shellcheck disable=SC2016 # $1 and $2 are the inner shell's
    setsid "$HERE/chug-split.sh" background bash -c '
        while :; do
            CARGO_TARGET_DIR="$1/bgtarget" cargo clean --release -q --manifest-path "$2/client/Cargo.toml" 2>/dev/null
            CARGO_TARGET_DIR="$1/bgtarget" cargo build --release -q --offline \
                --manifest-path "$2/client/Cargo.toml" -p myna-desktop || sleep 5
        done' _ "$OUT" "$TREE" >"$OUT/load.log" 2>&1 &
    LOAD_PID=$!
}

wait_window() {
    local m
    while m=$(date +%-M); [ "$m" -lt 15 ] || [ "$m" -gt 40 ]; do sleep 20; done
    while systemctl --user is-active --quiet backup.service; do sleep 20; done
}

run() { # label
    wait_window
    echo "split-proof: $1 at $(date +%T)"
    (
        cd "$TREE"
        timeout --kill-after=30 840 "$HERE/chug-split.sh" measured \
            uv run --project server --isolated --no-dev --extra parakeet --extra benchmarker \
            python "$HERE/perf_gate.py" --tree "$TREE" --bin-dir "$BIN" --guard-model "$GUARD" \
            --journeys "$JOURNEYS" --no-baseline-check --label "$1" --corpus "$HERE/../corpus/perf-src" \
            --metrics-out "$OUT/ab-$1.json"
    ) 2>&1 | tee "$OUT/ab-$1.out"
}

for n in $(seq "$PAIRS"); do
    run "A$n"
    start_load
    sleep 90 # the build is at full stride before the gate starts
    uptime >"$OUT/load-B$n.txt"
    run "B$n"
    stop_load
done
python3 "$HERE/ab_report.py" "$OUT" | tee "$OUT/report.txt"
