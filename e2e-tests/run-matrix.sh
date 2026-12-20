#!/usr/bin/env bash
# shellcheck disable=SC2317  # cleanup runs from traps
# Run suites across targets from their provisioned snapshots, several VMs at
# a time, and print a pass/fail table with timings. The binary is built once.
# However it ends (done, failed, Ctrl-C, killed), no suite copy is left and
# every target VM is stopped.
#
# Usage: run-matrix.sh [--jobs N] [--targets "gnome:noble xubuntu:noble ..."] [SUITE ...]
#   --jobs N     targets at once (default 5: chug's VM budget; each runs its
#                suites one after another, a 6GiB/3-vCPU copy at a time)
#   --targets L  default: every e2e VM that exists
#   SUITE ...    default: every suite
# E2E_MYNA_SNAP, E2E_VM_MEMORY and the rest of run-suite.sh's environment
# apply. Logs: .run/matrix/<desktop>-<release>.log; artifacts as run-suite.sh,
# the screenshots in .run/artifacts/screenshots-<desktop>-<release>/.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=e2e-tests/vm/lib.sh
source "$HERE/vm/lib.sh"

JOBS=5 TARGETS='' SUITES=()
while [ $# -gt 0 ]; do
    case $1 in
        --jobs) JOBS=$2; shift 2 ;;
        --targets) TARGETS=$2; shift 2 ;;
        -h|--help) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) SUITES+=("$1"); shift ;;
    esac
done
[ -z "${E2E_COVERAGE:-}" ] || { echo "E2E_COVERAGE needs run-suite.sh, which builds the instrumented binary itself" >&2; exit 2; }
[ -n "$TARGETS" ] || TARGETS=$(existing_targets | tr '\n' ' ')
JOBS_DIR=$RUN_DIR/matrix

# shellcheck disable=SC2329 # runs on exit
cleanup() {
    trap '' INT TERM
    kill_jobs
    for t in $TARGETS; do stop_target "$t"; done
}
trap cleanup EXIT
trap 'exit 130' INT TERM
rm -rf "$JOBS_DIR"

first=${TARGETS%% *}
echo "== building once (as $first)"
"$HERE/run-suite.sh" --build-only --desktop "${first%%:*}" --release "${first##*:}"
BINARY=$RUN_DIR/myna-config

# shellcheck disable=SC2329 # runs through parallel_jobs
suites_on() {
    E2E_SHOTS_DIR=$RUN_DIR/artifacts/screenshots-${1/:/-} \
        "$HERE/run-suite.sh" --binary "$BINARY" --desktop "${1%%:*}" --release "${1##*:}" "${SUITES[@]}"
}

echo "== $TARGETS ($JOBS at a time, pool ${E2E_POOL:-default})"
started=$EPOCHSECONDS
rc=0
# shellcheck disable=SC2086 # a word per target
parallel_jobs "$JOBS" suites_on $TARGETS || rc=1

printf '\n%-18s %-18s %-8s %s\n' TARGET SUITE RESULT TIME
for t in $TARGETS; do
    log=$JOBS_DIR/${t/:/-}.log
    found=''
    while read -r _ suite state rcs verdict _ secs; do
        found=1
        case $state in
            done)
                result=FAIL
                [ "${rcs#rc=}" != 0 ] || result=pass
                [ "$verdict" != '(inconclusive)' ] || result=INCONCLUSIVE
                printf '%-18s %-18s %-8s %dm%02ds\n' "$t" "${suite%:}" "$result" $((${secs%s} / 60)) $((${secs%s} % 60)) ;;
            SKIPPED,) printf '%-18s %-18s %-8s\n' "$t" "${suite%:}" SKIPPED ;;
            *) printf '%-18s %-18s %-8s\n' "$t" "${suite%:}" 'not run' ;;
        esac
    done < <(grep -E '^== [a-z0-9-]+: (done rc=[0-9]+ \([a-z0-9]+\) in [0-9]+s$|SKIPPED, |not run, )' "$log" 2>/dev/null || true)
    [ -n "$found" ] || printf '%-18s %-18s %-8s %s\n' "$t" '(none ran)' FAIL "see $log"
    s=$(cat "$JOBS_DIR/${t/:/-}.sec" 2>/dev/null || echo 0)
    printf '%-18s %-18s %-8s %dm%02ds\n' "$t" total "$([ "$(cat "$JOBS_DIR/${t/:/-}.rc" 2>/dev/null || echo 1)" = 0 ] && echo ok || echo FAIL)" $((s / 60)) $((s % 60))
done
s=$((EPOCHSECONDS - started))
printf 'wall %dm%02ds; logs in %s\n' $((s / 60)) $((s % 60)) "$JOBS_DIR"
exit $rc
