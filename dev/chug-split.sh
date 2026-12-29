#!/bin/bash
# Split chug's cores so a measured job has a half to itself while builds, tests
# and VMs run on the other, without waiting for each other.
#
# chug is a Ryzen 9 7950X3D: two CCDs, each with its own L3, and a thread's
# sibling 16 higher. The measured half is CCD1 (8-15,24-31), the background
# half CCD0 (0-7,16-23); CHUG_MEASURED_CPUS and CHUG_BACKGROUND_CPUS override.
# Affinity is inherited by everything a command starts, which is what makes
# cargo's jobs, a test run and a `systemd-run --user --scope` scope stay on
# their half.
#
#   chug-split.sh measured CMD...   CMD on the measured half
#   chug-split.sh background CMD... CMD on the background half
#   chug-split.sh vm NAME           pin an LXD VM's vCPUs to the background half
#   chug-split.sh show              the two halves and what runs on each
#
# This isolates cores and their L3, not the memory bus, the SSDs or the power
# budget the package shares; tests/proofs of what that costs a measurement are
# in dev/split-proof.sh. Never run a job on the measured half that is not
# measuring.
set -euo pipefail
MEASURED=${CHUG_MEASURED_CPUS:-8-15,24-31}
BACKGROUND=${CHUG_BACKGROUND_CPUS:-0-7,16-23}

usage() { sed -n '2,/^set -/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }
[ $# -ge 1 ] || usage
mode=$1
shift
case $mode in
    measured)
        [ $# -ge 1 ] || usage
        exec taskset -c "$MEASURED" "$@"
        ;;
    background)
        [ $# -ge 1 ] || usage
        exec taskset -c "$BACKGROUND" "$@"
        ;;
    vm)
        [ $# -eq 1 ] || usage
        lxc config set "$1" limits.cpu "$BACKGROUND"
        echo "$1: vCPUs pinned to $BACKGROUND (takes effect at the next start)"
        ;;
    show)
        echo "measured   $MEASURED"
        echo "background $BACKGROUND"
        # PSR is where a process last ran: a process on the wrong half is named.
        ps -eo psr=,pcpu=,pid=,comm= --sort=-pcpu | awk -v m="$MEASURED" -v b="$BACKGROUND" '
            function inset(cpu, set,   n, i, r, lo, hi, parts) {
                n = split(set, parts, ",")
                for (i = 1; i <= n; i++) {
                    split(parts[i], r, "-"); lo = r[1]; hi = (r[2] == "") ? r[1] : r[2]
                    if (cpu >= lo && cpu <= hi) return 1
                }
                return 0
            }
            $2 > 20 { printf "%5.1f%% cpu%-3d %-7s %s (%s half)\n", $2, $1, $3, $4, inset($1, m) ? "measured" : "background" }'
        ;;
    *) usage ;;
esac
