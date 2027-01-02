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
#   SOAK_DEVICE   cpu (default) or cuda: parakeet on the NVIDIA GPU, as the
#                 gpu-nvidia engine runs it. The driver is installed here and
#                 loaded without a reboot; the CUDA stack and the fp32 model
#                 are the published snap's components, the server is the tree's.
#   SOAK_MACHINE  1: also sample the load average, thermal zones and the
#                 frequency of the server's cpus (a machine row a sample)
#   LAB_GUARD     none: no language guard detector, so none is measured
set -eux
HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
# shellcheck source=tests/testflinger/measure-lib.sh
. "$HERE/measure-lib.sh"

ENGINE=${SOAK_ENGINE:-parakeet}
HOURS=${SOAK_HOURS:-2}
DEVICE=${SOAK_DEVICE:-cpu}
lab_machine
measure_setup
server_args=()
if [ "$DEVICE" = cuda ]; then
    [ "$ENGINE" = parakeet ] || { echo "SOAK_DEVICE=cuda is the parakeet engine's" >&2; exit 2; }
    measure_cuda
    MODEL=$CUDA_MODEL
    server_args=(--python "$HERE/out/cuda-python" --server-arg=--device --server-arg=cuda)
else
    MODEL=$(measure_model "$ENGINE")
fi
lab_governor

# A quarter of the segment each for the warm-up and the two windows the drift
# compares, at most the half hour a four hour soak uses.
SPAN=$(awk -v h="$HOURS" 'BEGIN { s = h * 900; if (s > 1800) s = 1800; printf "%d", s }')
extra=parakeet
case $ENGINE in whisper | nemotron) extra=$ENGINE ;; esac
cd "$REPO_DIR"
# The job log is all a detached soak shows before it ends: say every two
# minutes how many sessions ran and how many typed text.
(
    trap 'exit 0' TERM
    while :; do
        sleep 120 &
        wait $!
        f="$HERE/out/sessions.jsonl"
        [ -s "$f" ] || { echo "progress $(date -Is): no session yet"; continue; }
        echo "progress $(date -Is): $(grep -c '"clip"' "$f") sessions, $(grep -c '"chars": [1-9]' "$f") with text, last: $(tail -n 1 "$f" | cut -c1-160)"
    done
) &
PROGRESS=$!
set +e
as_lab_user env MYNA_SOAK_MACHINE="${SOAK_MACHINE:-0}" uv run --project server --isolated --no-dev --extra "$extra" --extra benchmarker \
    python dev/soak.py --engine "$ENGINE" --model "$MODEL" --hours "$HOURS" "${server_args[@]}" \
    --warmup "$SPAN" --window "$SPAN" --out "$HERE/out" 2>&1 | tee "$HERE/out/soak-report.out"
rc=${PIPESTATUS[0]}
set -e
kill "$PROGRESS" 2>/dev/null || true

if [ "$rc" != 0 ]; then
    # Why the session driver or the server stopped, where the job log shows it.
    tail -n 60 "$HERE/out/session.err" "$HERE/out/session.out" "$HERE/out/server.log" 2>&1 || true
fi
cp "$HERE/out/server.log" "$HERE/out/server.out" || true
cp "$HERE/out/session.err" "$HERE/out/session-err.out" || true
tar -C "$HERE/out" -czf "$HERE/out/daemon-logs.out" daemon 2>/dev/null || true
cat > "$HERE/out/segment.json" <<JSON
{"engine": "$ENGINE", "device": "$DEVICE", "hours": $HOURS, "segment": ${SOAK_SEGMENT:-1}, "warmup": $SPAN, "window": $SPAN,
 "commit": "$(git -C "$REPO_DIR" rev-parse HEAD)", "host": "$(hostname)"}
JSON
exit "$rc"
