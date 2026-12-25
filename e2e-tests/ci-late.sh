#!/usr/bin/env bash
# The branch's own builds, for run-suite.sh (E2E_LATE_INPUTS) to take just
# before the first suite that installs them: the tree's myna snap and, for a
# branch that built any, its backends. e2e.yml's shards wait for the late job's
# marker (ci-wait.sh) and download the artifacts of the jobs that build them into
# LATE_DIR (default ci-late)
# before the first suite, so this reads the disk and makes no API call: a
# shard that polled the API for them hit the installation's rate limit in
# run 51191953802 (about 90 shards, six pages of jobs every 15 s). Prints the
# E2E_* variables that name them, one NAME=VALUE a line on stdout.
#
# LATE_BACKENDS=0 (an upgrade run) leaves the backends out. Reads E2E_ZH_DIR
# (where the translation snap goes).
set -euo pipefail

DIR=${LATE_DIR:-ci-late}
say() { echo "ci-late: $*" >&2; }

snap=$(find "$PWD/$DIR/myna-snap" -name "myna_*_amd64.snap" 2>/dev/null | head -1)
[ -n "$snap" ] || { say "no myna snap in $DIR/myna-snap"; exit 1; }
echo "E2E_MYNA_SNAP=$snap"
[ "${LATE_BACKENDS:-1}" = 1 ] || exit 0

[ -f "$DIR/meta/branch" ] || { say "no $DIR/meta/branch: the backends-meta artifact did not come"; exit 1; }
BUILT=$(tr -d '\n' < "$DIR/meta/branch")
[ -n "$BUILT" ] || { say "none built: main's stand"; exit 0; }

dir=$PWD/$DIR/branch-backends
[ -d "$dir" ] || { say "built ($BUILT) but no $DIR/branch-backends"; exit 1; }
for s in $BUILT; do
    snap=$(ls "$dir"/myna-"$s"_*.snap)
    case $s in
        piper) echo "E2E_PIPER_DIR=$dir" ;;
        translation)
            # Only a shard running a zh suite has E2E_ZH_DIR.
            [ -n "${E2E_ZH_DIR:-}" ] || continue
            cp "$snap" "$E2E_ZH_DIR/myna-translation.snap"
            cp "$dir"/myna-translation+*.comp "$E2E_ZH_DIR/" ;;
        *)
            echo "E2E_${s^^}_SNAP=$snap"
            echo "E2E_${s^^}_COMP=$(echo "$dir"/myna-"$s"+*.comp)" ;;
    esac
done
