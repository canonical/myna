#!/usr/bin/env bash
# Run a Flatpak lab probe from here: sync this tree to the lab host, build the
# probe binaries in the noble container (their glibc runs in every Flatpak
# runtime), and drive flatpak-vm.sh there. Results in $MYNA_LAB_OUT/flatpak/.
#   MYNA_LAB_HOST=chug dev/lab/flatpak.sh prep   DESKTOP RELEASE
#   MYNA_LAB_HOST=chug dev/lab/flatpak.sh run    DESKTOP RELEASE PROBE [FILE...]
#   MYNA_LAB_HOST=chug dev/lab/flatpak.sh drop   DESKTOP RELEASE
# BINS=none builds nothing. BINS, cargo examples (default "myna-desktop:myna-flatpak-probe myna-desktop:myna-flatpak-mic"):
# PACKAGE:BINARY to build and push. FILEs are pushed beside the probe;
# flatpak-lib.sh always is.
# shellcheck disable=SC2029 # the remote commands are built here on purpose
set -euo pipefail
TREE=$(cd "$(dirname "$0")/../.." && pwd)
HOST=${MYNA_LAB_HOST:?set MYNA_LAB_HOST}
ROOT=${MYNA_LAB_ROOT:-myna-lab}
ACTION=$1 DESKTOP=$2 RELEASE=$3 PROBE=${4:-}
[ $# -lt 4 ] || shift 4
BINS=${BINS:-"myna-desktop:myna-flatpak-probe myna-desktop:myna-flatpak-mic"}
NAME=lane-flatpak
SRC=$ROOT/src/$NAME
ssh "$HOST" "mkdir -p $SRC $ROOT/tmp $ROOT/run/flatpak/push"
(cd "$TREE" && git ls-files -co --exclude-standard -z | rsync -a --from0 --files-from=- --delete-missing-args . "$HOST:$SRC/")
(cd "$TREE" && dev/version.sh) | ssh "$HOST" "cat > $SRC/client/.version"
if [ "$ACTION" = run ]; then
    ssh "$HOST" "rm -rf $ROOT/run/flatpak/push && mkdir -p $ROOT/run/flatpak/push"
    cargo_args='' files=''
    # BINS=none: the probe runs what the Flatpak holds, nothing is built for it.
    if [ "$BINS" != none ]; then
        for b in $BINS; do cargo_args+=" -p ${b%%:*} --example ${b##*:}"; files+=" ${b##*:}"; done
        ssh "$HOST" "bash $SRC/dev/lab/noble-builder.sh $ROOT $NAME '$cargo_args' '$files'"
        ssh "$HOST" "cp $ROOT/run/$NAME/push-noble/* $ROOT/run/flatpak/push/"
    fi
    # HUD=1: myna-hud and the layer-shell library it links, from the noble HUD builder.
    if [ -n "${HUD:-}" ]; then
        ssh "$HOST" "bash $SRC/dev/lab/noble-hud-builder.sh $ROOT $NAME && cp $ROOT/run/$NAME/push-noble/myna-hud $ROOT/run/$NAME/push-noble/libgtk4-layer-shell.so.0 $ROOT/run/flatpak/push/"
    fi
    # PROBE_C=probes/x.c: a C helper, built in the same container.
    if [ -n "${PROBE_C:-}" ]; then
        rsync -a "$TREE/dev/lab/probes/$PROBE_C" "$HOST:$ROOT/tmp/"
        ssh "$HOST" "R=\$(realpath $ROOT) && lxc exec lab-build-noble -- sh -c 'dpkg -s libwayland-dev >/dev/null 2>&1 || apt-get install -y -qq libwayland-dev' </dev/null \
            && lxc exec lab-build-noble --user \$(id -u) -- gcc -O1 -o \$R/run/flatpak/push/${PROBE_C%.c} \$R/tmp/$PROBE_C -lwayland-client </dev/null"
    fi
    extra=("$TREE/dev/lab/probes/$PROBE" "$TREE/dev/lab/probes/flatpak-lib.sh")
    for f in "$@"; do extra+=("$f"); done
    rsync -a "${extra[@]}" "$HOST:$ROOT/run/flatpak/push/"
fi
rc=0
# Nothing starts on the lab host while an exclusive perf run is wanted
# (~/perf-gate.want-x): wait for it to go, take the shared lock, and give the
# turn back (exit 75, try again) if the want appeared meanwhile.
remote="cd $SRC && LAB_PROBE_TIMEOUT=${LAB_PROBE_TIMEOUT:-900} FP_BASE=${FP_BASE:-} FP_GNOME=${FP_GNOME:-} FP_PREBUILT=${FP_PREBUILT:-} FP_SRC=${FP_SRC:-}"
while :; do
    while ssh "$HOST" "[ -e ~/perf-gate.want-x ]"; do sleep 20; done
    rc=0
    ssh "$HOST" "$remote flock -s ~/perf-gate.lock bash -c '[ ! -e ~/perf-gate.want-x ] || exit 75; exec bash dev/lab/flatpak-vm.sh $ACTION $DESKTOP $RELEASE $PROBE'" || rc=$?
    [ "$rc" = 75 ] || break
done
if [ "$ACTION" = run ]; then
    out=${MYNA_LAB_OUT:-$HOME/.cache/agent-tmp/myna/lab}/flatpak/$DESKTOP-$RELEASE
    mkdir -p "$out"
    rsync -a --delete "$HOST:$ROOT/run/flatpak/out/$DESKTOP-$RELEASE/" "$out/"
    echo "results: $out"
fi
exit $rc
