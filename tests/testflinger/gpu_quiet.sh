#!/usr/bin/env bash
# Wait until nothing else is using the card or the CPUs, so a timing means
# something: no other compute process over 200 MiB, the GPU under 10% and the
# 1 minute load under LOAD (default 16), three polls in a row.
# Usage: gpu_quiet.sh [MAX_WAIT_S]
set -u
deadline=$((SECONDS + ${1:-14400}))
ok=0
while [ $SECONDS -lt "$deadline" ]; do
    busy=$(nvidia-smi --query-compute-apps=used_memory --format=csv,noheader,nounits | awk '$1 > 200' | wc -l)
    util=$(nvidia-smi --query-gpu=utilization.gpu --format=csv,noheader,nounits)
    load=$(cut -d' ' -f1 /proc/loadavg | cut -d. -f1)
    if [ "$busy" -eq 0 ] && [ "$util" -lt 10 ] && [ "$load" -lt "${LOAD:-16}" ]; then
        ok=$((ok + 1))
    else
        ok=0
    fi
    [ $ok -ge 3 ] && exit 0
    sleep 20
done
echo "gpu_quiet: still busy after the wait (apps over 200 MiB $busy, util $util, load $load)" >&2
exit 1
