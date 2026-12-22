#!/usr/bin/env bash
# The lab host's half of check.sh: boot a copy of each target's e2e VM, run
# the probe in it beside the binaries, bring its out/ back. Not run by hand.
# Usage: on-host.sh ROOT NAME SNAPSHOT KEEP PROBE TARGET...
set -uo pipefail
ROOT=$1 NAME=$2 SNAP=$3 KEEP=$4 PROBE=$5; shift 5
ROOT=$(realpath "$ROOT")
RUN=$ROOT/run/$NAME
# shellcheck source=e2e-tests/vm/lib.sh
source "$ROOT/src/$NAME/e2e-tests/vm/lib.sh"
t0=$EPOCHSECONDS
# Boot COPY of the target's VM, run the probe in it, bring its out/ back.
attempt() {
    local desktop=$1 copy=$2 src=$3 out=$4 release=$5 probe
    lxc delete --force "$copy" 2>/dev/null
    lxc copy "$src/$SNAP" "$copy" -c limits.cpu="$E2E_VM_CPUS" -c limits.memory="$E2E_VM_MEMORY" || return 1
    lxc start "$copy" || return 1
    echo "[$copy $((EPOCHSECONDS - t0))s] started"
    local up=''
    for _ in $(seq 120); do
        if on_vm "$copy" "$(session_up)" >/dev/null 2>&1; then up=1; break; fi
        sleep 1
    done
    [ -n "$up" ] || { echo "desktop never came up"; return 1; }
    echo "[$copy $((EPOCHSECONDS - t0))s] desktop up"
    on_vm "$copy" 'rm -rf ~/lab && mkdir -p ~/lab/out'
    for f in "$RUN"/push/*; do
        [ -f "$f" ] && lxc file push -q --uid 1000 --gid 1000 "$f" "$copy/home/ubuntu/lab/"
    done
    # Binaries built for noble's glibc replace the host's for noble VMs.
    if [ "$release" = noble ] && [ -d "$RUN/push-noble" ]; then
        for f in "$RUN"/push-noble/*; do
            [ -f "$f" ] && lxc file push -q --uid 1000 --gid 1000 "$f" "$copy/home/ubuntu/lab/"
        done
    fi
    # The noble build of the HUD stages the layer-shell library it links; the
    # other releases' images lack it too.
    if [ "$release" != noble ] && [ -f "$RUN/push-noble/libgtk4-layer-shell.so.0" ]; then
        lxc file push -q --uid 1000 --gid 1000 "$RUN/push-noble/libgtk4-layer-shell.so.0" "$copy/home/ubuntu/lab/"
    fi
    on_vm "$copy" "cd ~/lab && chmod +x * 2>/dev/null; LAB_DESKTOP=$desktop LD_LIBRARY_PATH=\$HOME/lab timeout ${LAB_PROBE_TIMEOUT:-300} bash ./$PROBE"
    probe=$?
    echo "probe exit $probe"
    echo "[$copy $((EPOCHSECONDS - t0))s] probe done"
    lxc file pull -q -r "$copy/home/ubuntu/lab/out/." "$out/"
    return "$probe"
}

one() {
    local desktop=${1%%:*} release=${1##*:} rc=0
    export E2E_DESKTOP=$desktop
    local copy=myna-lab-$desktop-$release-$NAME out=$RUN/out/$desktop-$release
    rm -rf "$out"; mkdir -p "$out" "$RUN/logs"
    attempt "$desktop" "$copy" "$(vm_name "$release")" "$out" "$release" > "$RUN/logs/$desktop-$release.log" 2>&1 || rc=$?
    [ -n "$KEEP" ] || lxc delete --force "$copy" >/dev/null 2>&1
    return "$rc"
}
pids=()
for t in "$@"; do one "$t" & pids+=($!); done
rc=0
for p in "${pids[@]}"; do wait "$p" || rc=1; done
for t in "$@"; do
    d=${t%%:*}-${t##*:}
    echo "######## $d"; cat "$RUN/logs/$d.log"
done
exit $rc
