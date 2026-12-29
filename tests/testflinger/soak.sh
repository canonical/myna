#!/bin/bash
# One segment of a dictation soak, run as root from a checkout on a lab
# machine: dev/soak.py dictates a clip every period through the tree's built
# daemon and one backend, samples every process each minute and judges the
# drift (the same run `make soak` does on chug). The lab's limits cut a job
# short of a long soak, so a soak is a chain of these segments, each a fresh
# process tree; dev/soak_join.py (run by the workflow) lays the segments' series
# end to end and judges each process in the segment it lived in.
#
#   SOAK_ENGINE   parakeet (default), whisper (WHISPER_MODEL, default small) or
#                 nemotron (the store's model component)
#   SOAK_HOURS    this segment's length, default 2
#   SOAK_SEGMENT  its number in the chain, recorded in segment.json
#   LAB_GUARD     none: no language guard detector, so none is measured
set -eux
HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
# shellcheck source=tests/testflinger/measure-lib.sh
. "$HERE/measure-lib.sh"

ENGINE=${SOAK_ENGINE:-parakeet}
HOURS=${SOAK_HOURS:-2}
lab_machine
measure_setup
MODEL=$(measure_model "$ENGINE")
lab_governor

# A quarter of the segment each for the warm-up and the two windows the drift
# compares, at most the half hour a four hour soak uses.
SPAN=$(awk -v h="$HOURS" 'BEGIN { s = h * 900; if (s > 1800) s = 1800; printf "%d", s }')
extra=parakeet
case $ENGINE in whisper | nemotron) extra=$ENGINE ;; esac
cd "$REPO_DIR"
set +e
as_lab_user uv run --project server --isolated --no-dev --extra "$extra" --extra benchmarker \
    python dev/soak.py --engine "$ENGINE" --model "$MODEL" --hours "$HOURS" \
    --warmup "$SPAN" --window "$SPAN" --out "$HERE/out" 2>&1 | tee "$HERE/out/soak-report.out"
rc=${PIPESTATUS[0]}
set -e

if [ "$rc" != 0 ]; then
    # Why the session driver or the server stopped, where the job log shows it.
    tail -n 60 "$HERE/out/session.err" "$HERE/out/session.out" "$HERE/out/server.log" 2>&1 || true
fi
cp "$HERE/out/server.log" "$HERE/out/server.out" || true
cp "$HERE/out/session.err" "$HERE/out/session-err.out" || true
tar -C "$HERE/out" -czf "$HERE/out/daemon-logs.out" daemon 2>/dev/null || true
cat > "$HERE/out/segment.json" <<JSON
{"engine": "$ENGINE", "hours": $HOURS, "segment": ${SOAK_SEGMENT:-1}, "warmup": $SPAN, "window": $SPAN,
 "commit": "$(git -C "$REPO_DIR" rev-parse HEAD)", "host": "$(hostname)"}
JSON
exit "$rc"
