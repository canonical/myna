#!/usr/bin/env bash
# shellcheck disable=SC2317  # cleanup runs from traps
# Bring every provisioned e2e VM up to date (apt full-upgrade, snap refresh,
# every stage replayed on top) without touching the live VM until its
# replacement is complete, and leave every VM stopped.
#
# Per target: a copy of the VM's `bare` snapshot is made beside it
# (<vm>-new), provision.sh upgrades it and replays the stages above `bare`
# with the apt proxy and the saved snapd cache (so nothing already fetched is
# downloaded again), then the old VM is renamed away, the new one takes its
# name and the old one is deleted. Failed or killed, the old VM is as it was.
# Snapshots are never edited in place: `lxc copy --refresh` over an instance
# that has snapshots silently destroys them (measured 2026-12-03).
#
# Usage: refresh.sh [--jobs N] [--targets "gnome:noble xubuntu:noble ..."]
#   --jobs N      VMs at once (default 5: chug's VM budget)
#   --targets L   default: every e2e VM that exists
# Needs E2E_FAKE_SNAP=PATH (or a built fake-snap/) for the dictation stage.
# E2E_PERF_LOCK=FILE (chug: ~/perf-gate.lock): each VM's copy and provision runs
# under `flock -s FILE`, and starts only while FILE's sibling `.want-x` file
# (perf-gate.want-x, an exclusive measurement waiting) does not exist, so qemu
# never overlaps a measurement. A running provision finishes; the next waits.
# Logs: .run/refresh/<desktop>-<release>.log
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=e2e-tests/vm/lib.sh
source "$HERE/lib.sh"

JOBS=5 TARGETS=''
while [ $# -gt 0 ]; do
    case $1 in
        --jobs) JOBS=$2; shift 2 ;;
        --targets) TARGETS=$2; shift 2 ;;
        -h|--help) sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
done
[ -n "$TARGETS" ] || TARGETS=$(existing_targets | tr '\n' ' ')
JOBS_DIR=$RUN_DIR/refresh
rm -rf "$JOBS_DIR"

# shellcheck disable=SC2329 # runs on exit
cleanup() {
    trap '' INT TERM
    kill_jobs
    local t d r
    for t in $TARGETS; do
        stop_target "$t"
        d=${t%%:*} r=${t##*:}
        lxc stop --force "$(E2E_DESKTOP=$d E2E_VM_SUFFIX=-new vm_name "$r")" 2>/dev/null || true
    done
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# shellcheck disable=SC2329 # runs through under_perf_lock
build_new() { # vm new desktop release: the heavy part of one refresh
    lxc delete --force "$2" 2>/dev/null || true
    lxc copy "$1/bare" "$2" -c limits.cpu="$E2E_VM_CPUS" -c limits.memory="$E2E_VM_MEMORY" || return 1
    E2E_VM_SUFFIX=-new E2E_UPGRADE=1 "$HERE/provision.sh" --desktop "$3" --release "$4"
}

# Every step checks its own result: parallel_jobs calls this behind `||`,
# where bash ignores `set -e` inside the function, so a killed or failed
# provision once went on to swap a half-built copy in and delete the VM.
# shellcheck disable=SC2329 # runs through parallel_jobs
refresh_one() {
    local d=${1%%:*} r=${1##*:} vm new
    vm=$(E2E_DESKTOP=$d vm_name "$r")
    new=$(E2E_DESKTOP=$d E2E_VM_SUFFIX=-new vm_name "$r")
    snapshots "$vm" | grep -qx bare || { echo "$vm has no bare snapshot: provision it first" >&2; return 1; }
    under_perf_lock build_new "$vm" "$new" "$d" "$r" || return 1
    # Only a copy with every stage the VM has, that provision.sh makes, replaces it.
    local stage
    for stage in $(snapshots "$vm"); do
        # A stage provision.sh no longer makes (`ready`, `seeded`) is dropped.
        grep -q "^ *stage $stage " "$HERE/provision.sh" || continue
        snapshots "$new" | grep -qx "$stage" || { echo "$new lacks stage $stage: $vm kept" >&2; return 1; }
    done
    [ "$(lxc list -f csv -c s "^$new\$")" = STOPPED ] || stop_vm "$new" || return 1
    lxc rename "$vm" "$vm-old" || return 1
    lxc rename "$new" "$vm" || { lxc rename "$vm-old" "$vm"; return 1; }
    lxc delete --force "$vm-old"
}

echo "== refreshing: $TARGETS (pool ${E2E_POOL:-default}, $JOBS at a time)"
started=$EPOCHSECONDS
rc=0
# shellcheck disable=SC2086 # a word per target
parallel_jobs "$JOBS" refresh_one $TARGETS || rc=1

printf '\n%-18s %-6s %s\n' TARGET RESULT TIME
for t in $TARGETS; do
    tag=${t/:/-}
    sec=$(cat "$JOBS_DIR/$tag.sec" 2>/dev/null || echo 0)
    printf '%-18s %-6s %dm%02ds\n' "$t" "$([ "$(cat "$JOBS_DIR/$tag.rc" 2>/dev/null || echo 1)" = 0 ] && echo ok || echo FAIL)" $((sec / 60)) $((sec % 60))
done
s=$((EPOCHSECONDS - started))
printf 'total %dm%02ds; logs in %s\n' $((s / 60)) $((s % 60)) "$JOBS_DIR"
exit $rc
