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
#   --channel  the store channel the backends are refreshed to (default
#          latest/edge/main, what CI's shards test)
#   --art  chug directory of the commit's builds (default: fetched from its
#          Ready run, kept per SHA under ~/.cache/agent-tmp/myna/gate-art): myna.snap, fake.snap, text.snap,
#          text-tagger.comp, myna-config, myna-hud-host, myna-config-RELEASE.deb
#
# Verdict, one line a job, then GATE GREEN SHA, or GATE RED with the first
# failed suite. Exit 0 green, 1 a suite failed, 3 an infra failure (a job
# timed out or never ran a suite: judge it again, it proves nothing), 2 usage.
# The commit's e2e-tests/ and suites run; the binaries are --art's, so a pass
# stands in for GitHub only for a change that is not in them (tests, CI).
set -uo pipefail

HOST=${CHUG_HOST:-192.168.1.101}
DESKTOP=gnome RELEASE=resolute JOBS=3 ART='' CHANNEL=latest/edge/main
while [ $# -gt 0 ]; do
    case $1 in
        --desktop) DESKTOP=$2; shift 2 ;;
        --release) RELEASE=$2; shift 2 ;;
        --jobs) JOBS=$2; shift 2 ;;
        --art) ART=$2; shift 2 ;;
        --channel) CHANNEL=$2; shift 2 ;;
        --) shift; break ;;
        -*) echo "unknown option $1" >&2; exit 2 ;;
        *) break ;;
    esac
done
[ $# -ge 2 ] || { sed -n '2,/^set -u/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }
SHA=$(git rev-parse --verify "$1^{commit}") || exit 2
shift
if [ "$JOBS" -lt 1 ] || [ "$JOBS" -gt 5 ]; then echo "--jobs is 1 to 5" >&2; exit 2; fi
SHORT=${SHA:0:12}
GATE=gate-$SHORT
ssh_() { ssh -o ControlMaster=no -o ControlPath=none "$HOST" "$@"; }

# The commit's own builds, from the Ready (or e2e) run on that SHA: the shards
# of that run took the same artifacts. Kept per SHA, and sent to chug once.
fetch_art() {
    local dir=$HOME/.cache/agent-tmp/myna/gate-art/$SHORT run n set
    set=$dir/set
    if [ ! -f "$set/myna-config" ]; then
        rm -rf "$dir/dl"; mkdir -p "$dir/dl" "$set"
        for run in $(gh api "repos/canonical/myna/actions/runs?head_sha=$SHA&per_page=50" --jq '.workflow_runs[]|select(.name=="Ready" or .name=="Ready targeted" or .name=="E2E")|.id' </dev/null); do
            gh api "repos/canonical/myna/actions/runs/$run/artifacts?per_page=100" --jq '.artifacts[]|select(.expired==false)|.name' </dev/null | grep -qx config-binary || continue
            for n in myna-snap "myna-deb-$RELEASE" config-binary text-snap fake-backend-snap; do
                gh run download "$run" -R canonical/myna -n "$n" -D "$dir/dl/$n" </dev/null >&2 || { echo "== gate: no $n in run $run" >&2; continue 2; }
            done
            cp "$dir"/dl/myna-snap/*.snap "$set/myna.snap"
            cp "$dir"/dl/fake-backend-snap/*.snap "$set/fake.snap"
            cp "$dir"/dl/text-snap/*.snap "$set/text.snap"
            cp "$dir"/dl/text-snap/*.comp "$set/text-tagger.comp"
            cp "$dir"/dl/config-binary/myna-config "$dir"/dl/config-binary/myna-hud-host "$set/"
            cp "$dir"/dl/myna-deb-"$RELEASE"/*.deb "$set/myna-config-$RELEASE.deb"
            chmod +x "$set/myna-config" "$set/myna-hud-host"
            echo "== gate: builds of run $run"
            break
        done
        rm -rf "$dir/dl"
    fi
    if [ ! -f "$set/myna-config" ] || [ ! -f "$set/myna-config-$RELEASE.deb" ]; then
      echo "== gate: no run on $SHORT with its builds (expired or none); pass --art" >&2; exit 3
    fi
    ART=$(ssh_ "echo \$HOME" </dev/null)/nightrig/art-$SHORT
    if ! ssh_ "mkdir -p $ART" </dev/null || ! rsync -a -e "ssh -o ControlMaster=no -o ControlPath=none" "$set/" "$HOST:$ART/" </dev/null; then
        echo "== gate: could not send the builds" >&2; exit 3
    fi
}

start=$(date +%s)
echo "== gate: $SHORT $DESKTOP $RELEASE: $* ($JOBS at a time)"
# The commit's tree, once, with a bare repository so run-suite.sh finds a top level.
git archive "$SHA" | ssh -o ControlMaster=no -o ControlPath=none "$HOST" \
    "rm -rf ~/nightrig/$GATE/src && mkdir -p ~/nightrig/$GATE/src && tar -x -C ~/nightrig/$GATE/src && git -C ~/nightrig/$GATE/src init -q" \
    || { echo "== gate: could not send the tree" >&2; exit 3; }
echo "== gate: tree sent in $(($(date +%s) - start))s"
[ -n "$ART" ] || fetch_art
echo "== gate: builds $ART ready in $(($(date +%s) - start))s"

running=$(ssh_ "lxc list -f csv -c s | grep -c RUNNING" </dev/null)
[ $((running + JOBS)) -le 5 ] || { echo "== gate: $running VMs run on chug, $JOBS more pass its budget of 5; use --jobs $((5 - running))" >&2; exit 3; }
OUT=$(mktemp -d "${TMPDIR:-$HOME/.cache/agent-tmp}/chug-gate.XXXXXX")
trap 'rm -r "$OUT"' EXIT
run_item() { # ITEM INDEX
    local item=$1 name=$GATE-$2 args
    case $item in
        ''|*[!0-9]*) args=$item ;;
        *) args="--shard $item" ;;
    esac
    # A job of its own: a name, the shared tree, the art's builds. The
    # backends are the store's CHANNEL, as CI's (the VM images carry them),
    # not sideloads of whatever nightrig/art last held.
    ssh_ "bash -s" > "$OUT/$2.out" 2>&1 <<REMOTE
set -u
umask 022
export PATH=\$HOME/.local/bin:/snap/bin:\$HOME/.cargo/bin:/usr/local/bin:\$PATH
ROOT=\$HOME/nightrig/$name
mkdir -p \$ROOT/logs
ln -sfn \$HOME/nightrig/$GATE/src \$ROOT/src
mkdir -p \$ROOT/src/e2e-tests/.run
[ -e \$ROOT/src/e2e-tests/.run/snapd-cache ] || ln -sfn \$HOME/nightrig/tree/e2e-tests/.run/snapd-cache \$ROOT/src/e2e-tests/.run/snapd-cache
A=$ART
export E2E_RUN_SUFFIX=-$name E2E_BACKEND_CHANNEL=$CHANNEL E2E_CHANNEL_IS_COMMIT=1
export E2E_MYNA_SNAP=\$A/myna.snap E2E_FAKE_SNAP=\$A/fake.snap E2E_TEXT_SNAP=\$A/text.snap
export E2E_TEXT_COMP=\$A/text-tagger.comp E2E_MYNA_DEB=\$A/myna-config-$RELEASE.deb
[ -e \$A/diarization.snap ] && export E2E_DIARIZATION_SNAP=\$A/diarization.snap E2E_DIARIZATION_COMP=\$A/diarization-model.comp
cd \$ROOT/src
LOG=\$ROOT/logs/$DESKTOP-$RELEASE-\$(date +%H%M%S).log
timeout \${E2E_TIMEOUT:-5400} e2e-tests/run-suite.sh --release $RELEASE --desktop $DESKTOP --binary \$A/myna-config $args > \$LOG 2>&1
rc=\$?
echo "log: \$LOG"
grep -E 'PASS|FAIL|SKIP|INCONCLUSIVE|^==|rc=' \$LOG | tail -40
exit \$rc
REMOTE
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
