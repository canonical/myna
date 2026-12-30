#!/usr/bin/env bash
# The lab host's nightly refresh (dev/lab/myna-lab-refresh.timer): bring
# the lab's copy of main up to date, then every provisioned e2e VM
# (e2e-tests/vm/refresh.sh: apt and snap updates, stages replayed, the old VM
# kept until the new one is complete), so nobody updates a VM inside a run.
# The backend cache is first seeded with the store's current backends
# (seed-cache.sh).
# Usage: refresh.sh [refresh.sh's options]
# Each VM's provision runs under the shared perf-gate lock and waits while an
# exclusive measurement is waiting (e2e-tests/vm/refresh.sh, E2E_PERF_LOCK).
# Environment: MYNA_LAB_ROOT (default ~/myna-lab), PERF_GATE_LOCK (default
# ~/perf-gate.lock). The fake backend snap is
# the newest $MYNA_LAB_ROOT/fake/*.snap.
set -euo pipefail
ROOT=$(realpath "${MYNA_LAB_ROOT:-$HOME/myna-lab}")
MAIN=$ROOT/main
[ -d "$MAIN/.git" ] || git clone -q https://github.com/canonical/myna.git "$MAIN"
git -C "$MAIN" fetch -q origin main
git -C "$MAIN" checkout -q -f --detach origin/main
fake=$(find "$ROOT/fake" -maxdepth 1 -name '*.snap' -printf '%T@ %p\n' 2>/dev/null | sort -nr | sed -n '1s/^[^ ]* //p')
"$MAIN/dev/lab/seed-cache.sh" || echo "seeding the backend cache failed; VMs fetch what they miss"
started=$EPOCHSECONDS
rc=0
E2E_PERF_LOCK=${PERF_GATE_LOCK:-$HOME/perf-gate.lock} E2E_FAKE_SNAP=$fake E2E_SNAPD_CACHE=$ROOT/snapd-cache TMPDIR=$ROOT/tmp "$MAIN/e2e-tests/vm/refresh.sh" "$@" || rc=$?
echo "refresh of $(git -C "$MAIN" rev-parse --short HEAD) took $((EPOCHSECONDS - started))s, rc=$rc"
exit $rc
