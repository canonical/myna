#!/bin/bash
# A soak longer than one lab job: submit.sh's soak suite once per segment, in
# a row, then dev/soak_join.py lays the segments' series end to end and judges
# each process in the segment it lived in. Each segment is a fresh machine
# state, so a leak is only seen when it shows inside one segment: make the
# segments as long as the lab's limits allow (a longer single job is a request
# to the lab managers, not something to work around here).
#
# Usage: chain-soak.sh QUEUE[,QUEUE...]
#   SOAK_ENGINE         parakeet (default) or whisper
#   SOAK_HOURS          the whole soak, default 4
#   SOAK_SEGMENT_HOURS  one job's share, default 2
#   SOAK_KEEP_MACHINE   non-empty: segments after the first skip provisioning
#   TEST_SECS_SEGMENT   override a segment's suite limit (default hours + 75 min)
# Results land in out/soak/artifacts/: segment-N/ per job and joined/.
# Exit 0 when every segment ran and no process drifted over the limit.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
QUEUE=${1:?usage: chain-soak.sh QUEUE[,QUEUE...]}
ENGINE=${SOAK_ENGINE:-parakeet}
TOTAL=${SOAK_HOURS:-4}
SEGMENT=${SOAK_SEGMENT_HOURS:-2}
OUT=$HERE/out/soak
KEEP=$HERE/out/soak-segments
SUBMIT=${SUBMIT:-$HERE/submit.sh}
rm -rf "$KEEP"
mkdir -p "$KEEP" "$OUT"

# Segment lengths in hours, the last one the remainder.
mapfile -t LENGTHS < <(awk -v t="$TOTAL" -v s="$SEGMENT" 'BEGIN {
    if (s <= 0 || t <= 0) exit 1
    while (t > 0.0001) { h = (t < s) ? t : s; printf "%.4f\n", h; t -= h } }') ||
    { echo "::error::SOAK_HOURS $TOTAL and SOAK_SEGMENT_HOURS $SEGMENT must be positive" >&2; exit 2; }

rc=0
n=0
for hours in "${LENGTHS[@]}"; do
    n=$((n + 1))
    echo "chain-soak: segment $n of ${#LENGTHS[@]}, $hours h of $ENGINE"
    # Setup (packages, toolchain, models, build) takes up to 75 minutes.
    secs=${TEST_SECS_SEGMENT:-$(awk -v h="$hours" 'BEGIN { printf "%d", h * 3600 + 4500 }')}
    # Later segments keep the machine the first one set up, when asked to.
    skip=
    [ "$n" = 1 ] || skip=${SOAK_KEEP_MACHINE:+1}
    TESTFLINGER_SKIP_PROVISION=$skip TESTFLINGER_ENV="SOAK_ENGINE=$ENGINE SOAK_HOURS=$hours SOAK_SEGMENT=$n" TEST_SECS=$secs \
        "$SUBMIT" "$QUEUE" soak || rc=1
    if [ -f "$OUT/artifacts/samples.jsonl" ]; then
        mv "$OUT/artifacts" "$KEEP/segment-$n"
    else
        echo "::error::segment $n left no samples: the job did not run the soak"
        # Kept: its logs are the only account of why.
        [ ! -d "$OUT/artifacts" ] || mv "$OUT/artifacts" "$KEEP/segment-$n-failed"
        rc=1
    fi
done

mkdir -p "$OUT/artifacts"
mv "$KEEP"/segment-* "$OUT/artifacts/" 2>/dev/null || true
segments=("$OUT"/artifacts/segment-*/)
if [ -e "${segments[0]}samples.jsonl" ]; then
    {
        echo "gate soak: $ENGINE, $TOTAL h in ${#LENGTHS[@]} segments of up to $SEGMENT h"
        python3 "$HERE/../../dev/soak_join.py" "${segments[@]}" --out "$OUT/artifacts/joined"
    } 2>&1 | tee "$OUT/artifacts/soak.log" || rc=1
else
    echo "gate soak: no segment ran" | tee "$OUT/artifacts/soak.log"
    rc=1
fi
exit "$rc"
