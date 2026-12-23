#!/usr/bin/env bash
# Rerun named e2e shards (or suites) of a commit on chug and print a verdict,
# for when a GitHub red was the platform's (502, 504, artifact, mirror) and
# not the commit's. It uses chug's provisioned VMs (pool `vms`, copy-on-write
# copies of their snapshots, never a provision) and ~/nightrig/run-e2e.sh.
#
# Usage: chug-gate.sh [--desktop gnome|xubuntu|kde] [--release R] [--jobs N]
#                     [--art DIR] SHA ITEM...
#   ITEM   a shard number (run-suite.sh --shard N) or a suite name
#   --jobs at most 5 run at once (chug's VM budget; default 3), each a VM
#   --art  chug directory of the built snaps, comps and binary
#          (default ~/nightrig/art: what the last night built)
#
# Verdict, one line a job, then GATE GREEN SHA, or GATE RED with the first
# failed suite. Exit 0 green, 1 a suite failed, 3 an infra failure (a job
# timed out or never ran a suite: judge it again, it proves nothing), 2 usage.
# The commit's e2e-tests/ and suites run; the binaries are --art's, so a pass
# stands in for GitHub only for a change that is not in them (tests, CI).
set -uo pipefail

HOST=${CHUG_HOST:-192.168.1.101}
DESKTOP=gnome RELEASE=resolute JOBS=3 ART=''
while [ $# -gt 0 ]; do
    case $1 in
        --desktop) DESKTOP=$2; shift 2 ;;
        --release) RELEASE=$2; shift 2 ;;
        --jobs) JOBS=$2; shift 2 ;;
        --art) ART=$2; shift 2 ;;
        --) shift; break ;;
        -*) echo "unknown option $1" >&2; exit 2 ;;
        *) break ;;
    esac
done
[ $# -ge 2 ] || { sed -n '2,/^set -u/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }
SHA=$(git rev-parse --verify "$1^{commit}") || exit 2
shift
[ "$JOBS" -ge 1 ] && [ "$JOBS" -le 5 ] || { echo "--jobs is 1 to 5" >&2; exit 2; }
SHORT=${SHA:0:12}
GATE=gate-$SHORT
ssh_() { ssh -o ControlMaster=no -o ControlPath=none "$HOST" "$@" </dev/null; }

start=$(date +%s)
echo "== gate: $SHORT $DESKTOP $RELEASE: $* ($JOBS at a time)"
# The commit's tree, once, with a bare repository so run-suite.sh finds a top level.
git archive "$SHA" | ssh -o ControlMaster=no -o ControlPath=none "$HOST" \
    "rm -rf ~/nightrig/$GATE/src && mkdir -p ~/nightrig/$GATE/src && tar -x -C ~/nightrig/$GATE/src && git -C ~/nightrig/$GATE/src init -q" \
    || { echo "== gate: could not send the tree" >&2; exit 3; }
echo "== gate: tree sent in $(($(date +%s) - start))s"

running=$(ssh_ "lxc list -f csv -c s | grep -c RUNNING")
[ $((running + JOBS)) -le 5 ] || { echo "== gate: $running VMs run on chug, $JOBS more pass its budget of 5; use --jobs $((5 - running))" >&2; exit 3; }
OUT=$(mktemp -d "${TMPDIR:-$HOME/.cache/agent-tmp}/chug-gate.XXXXXX")
trap 'rm -r "$OUT"' EXIT
run_item() { # ITEM INDEX
    local item=$1 name=$GATE-$2 args
    case $item in
        ''|*[!0-9]*) args=$item ;;
        *) args="--shard $item" ;;
    esac
    # A job of its own: a name, a src that is the shared tree, optionally its own art.
    ssh_ "mkdir -p ~/nightrig/$name && ln -sfn ~/nightrig/$GATE/src ~/nightrig/$name/src
          ${ART:+ln -sfn $ART ~/nightrig/$name/art}
          ~/nightrig/run-e2e.sh $name $DESKTOP $RELEASE $args" > "$OUT/$2.out" 2>&1
    echo $? > "$OUT/$2.rc"
}
items=("$@")
for i in "${!items[@]}"; do
    while [ "$(jobs -rp | wc -l)" -ge "$JOBS" ]; do sleep 5; done
    run_item "${items[$i]}" "$i" &
    sleep 3
done
wait

red=0 infra=0
for i in "${!items[@]}"; do
    rc=$(cat "$OUT/$i.rc" 2>/dev/null || echo 255)
    log=$OUT/$i.out
    suites=$(grep -c '^== .*: done rc=' "$log")
    failed=$(grep -h '^== .*: done rc=' "$log" | grep -v 'done rc=0 ' | sed 's/^== //')
    fails=$(grep -h '^FAIL' "$log" | head -5)
    if [ "$rc" = 0 ] && [ "$suites" -gt 0 ]; then
        echo "ok     ${items[$i]}: $suites suites"
    elif [ "$rc" = 124 ] || [ "$suites" = 0 ] || grep -q 'INCONCLUSIVE' "$log"; then
        echo "INFRA  ${items[$i]}: rc=$rc, $suites suites ran"
        tail -3 "$log" | sed 's/^/         /'
        infra=1
    else
        echo "RED    ${items[$i]}: rc=$rc"
        printf '%s\n%s\n' "$failed" "$fails" | sed 's/^/         /'
        red=1
    fi
done
took=$(($(date +%s) - start))
if [ $red = 1 ]; then echo "GATE RED $SHORT in ${took}s"; exit 1; fi
if [ $infra = 1 ]; then echo "GATE INCONCLUSIVE $SHORT in ${took}s"; exit 3; fi
echo "GATE GREEN $SHORT in ${took}s"
