#!/usr/bin/env bash
# shellcheck disable=SC2029  # the lab paths expand here on purpose
# Try this tree's client binaries on real desktops in about a minute: the
# inner loop of a desktop change, not a merge gate (no snap, no deb, no
# suite). The lab host builds the binaries into one target directory every
# checkout shares, boots a copy-on-write copy of each target's provisioned
# e2e VM, runs PROBE there as the desktop's user beside the binaries, brings
# its out/ back and deletes the copies.
#
# Usage: dev/lab/check.sh --steps FILE [options]                   (Settings)
#        dev/lab/check.sh --bin NAME[,NAME] --probe FILE [options]  (the rest)
#   --steps FILE   drive Myna Settings through FILE, one e2e driver step a
#                  line (e2e-tests/tools/shot-driver.py lists them; example:
#                  dev/lab/probes/when-to-transcribe.steps). Runs on all
#                  three desktops from the `rig` snapshot (Parakeet
#                  connected, Whisper installed) unless told otherwise
#   --bin L        client binaries to build and push: PACKAGE (its binary of
#                  the same name) or PACKAGE:BINARY, e.g. myna-config:myna-hud-host
#   --probe FILE   bash script run in each VM from ~/lab, as the user, with
#                  the desktop's environment and LAB_DESKTOP=<desktop>; it
#                  writes what it saw to ~/lab/out/
#   --files L      more files to push beside it (comma-separated); the
#                  probe runs with LD_LIBRARY_PATH=~/lab, so a library the
#                  image lacks can go here
#   --targets L    default "kde:resolute xubuntu:noble"; the binaries for a
#                  noble target are built in a noble container on the lab host
#   --snapshot S   default bare (no Myna at all); see e2e-tests/AGENTS.md
#   --keep         leave the copies running (delete them yourself)
#   --tree DIR     the checkout to try (default: the one around this script)
# Environment: MYNA_LAB_HOST (ssh destination, required), MYNA_LAB_ROOT
# (directory on it, default ~/myna-lab). Results: $MYNA_LAB_OUT (default
# ~/.cache/agent-tmp/myna/lab)/<checkout>/<desktop>-<release>/.
set -euo pipefail

TREE=$(cd "$(dirname "$0")" && git rev-parse --show-toplevel) BINS='' PROBE='' FILES='' TARGETS='' SNAP='' KEEP='' STEPS=''
while [ $# -gt 0 ]; do
    case $1 in
        --steps) STEPS=$2; shift 2 ;;
        --bin) BINS=${2//,/ }; shift 2 ;;
        --probe) PROBE=$2; shift 2 ;;
        --files) FILES=${2//,/ }; shift 2 ;;
        --targets) TARGETS=$2; shift 2 ;;
        --snapshot) SNAP=$2; shift 2 ;;
        --keep) KEEP=1; shift ;;
        --tree) TREE=$(cd "$2" && git rev-parse --show-toplevel); shift 2 ;;
        -h|--help) sed -n '3,/^[^#]/{/^#/s/^# \{0,1\}//p}' "$0"; exit 0 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
done
HOST=${MYNA_LAB_HOST:?set MYNA_LAB_HOST to the lab machine (ssh destination)}
ROOT=${MYNA_LAB_ROOT:-myna-lab}
if [ -n "$STEPS" ]; then
    [ -f "$STEPS" ] || { echo "no file $STEPS" >&2; exit 2; }
    BINS=${BINS:-myna-config} PROBE=$TREE/dev/lab/probes/settings.sh
    FILES+=" $(echo "$TREE"/e2e-tests/tools/{shot.sh,shot-driver.py} "$TREE"/client/data/glib-2.0/schemas/*.gschema.xml)"
    TARGETS=${TARGETS:-gnome:resolute kde:resolute xubuntu:resolute} SNAP=${SNAP:-rig}
fi
TARGETS=${TARGETS:-kde:resolute xubuntu:noble} SNAP=${SNAP:-bare}
if [ -z "$BINS" ] || [ ! -f "$PROBE" ]; then echo "--bin and --probe FILE are needed" >&2; exit 2; fi
# Captions need libadwaita 1.6 and gtk4-layer-shell, which noble's archive
# lacks (CI's test-noble builds only myna-config, on libadwaita 1.5). The HUD
# is built there against the gnome-46-2404 SDK, as the snap is, and runs on
# that content snap's libraries (probes/desktop-lib.sh, hud_binary).
NOBLE_BINS=''
case " $TARGETS " in
    *:noble\ *)
        for b in $BINS; do
            case ${b%%:*} in
                myna-captions)
                    echo "noble cannot build or run ${b%%:*}: use --targets \"kde:resolute xubuntu:resolute\"" >&2
                    exit 2 ;;
                myna-hud) ;;
                *) NOBLE_BINS+=" $b" ;;
            esac
        done ;;
esac
for f in $FILES; do [ -f "$f" ] || { echo "no file $f" >&2; exit 2; }; done

TOP=$TREE
NAME=$(basename "$TOP" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9\n' - | cut -c1-24)
OUT=${MYNA_LAB_OUT:-$HOME/.cache/agent-tmp/myna/lab}/$NAME
SRC=$ROOT/src/$NAME
started=$EPOCHSECONDS
phase() { echo "[lab $((EPOCHSECONDS - started))s] $*"; }

phase "sync $NAME to $HOST"
ssh "$HOST" "rm -rf $ROOT/run/$NAME/push $ROOT/run/$NAME/push-noble && mkdir -p $SRC $ROOT/target $ROOT/tmp $ROOT/run/$NAME/push"
(cd "$TOP" && git ls-files -co --exclude-standard -z \
    | rsync -a --from0 --files-from=- --delete-missing-args . "$HOST:$SRC/")
probe_files=("$PROBE")
for f in $FILES; do probe_files+=("$f"); done
# No .git there: the builds read the version staged beside the workspace.
(cd "$TOP" && dev/version.sh) | ssh "$HOST" "cat > $SRC/client/.version"
rsync -a "${probe_files[@]}" "$HOST:$ROOT/run/$NAME/push/"
[ -z "$STEPS" ] || rsync -a "$STEPS" "$HOST:$ROOT/run/$NAME/push/settings.steps"
rsync -a "$(dirname "$0")/on-host.sh" "$HOST:$ROOT/run/$NAME/"

phase "build $BINS"
pkgs=''
files=''
for b in $BINS; do pkgs+=" -p ${b%%:*} --bin ${b##*:}"; files+=" ${b##*:}"; done
# One target directory for every checkout: the dependencies are built once.
ssh "$HOST" "R=\$(realpath $ROOT) && cd $SRC/client && export PATH=\$HOME/.cargo/bin:\$PATH \
    TMPDIR=\$R/tmp CARGO_TARGET_DIR=\$R/target && cargo build -q $pkgs \
    && for b in $files; do cp \$R/target/debug/\$b \$R/run/$NAME/push/; done"

# A noble VM's glibc is older than the host's: its binaries come from a noble container.
case " $TARGETS " in
    *:noble\ *)
        phase "build $BINS for noble"
        nc='' nf=''
        for b in $NOBLE_BINS; do nc+=" -p ${b%%:*} --bin ${b##*:}"; nf+=" ${b##*:}"; done
        if [ -n "$nc" ]; then
            ssh "$HOST" "bash $SRC/dev/lab/noble-builder.sh $ROOT $NAME '$nc' '$nf'"
        fi
        case " $BINS " in
            *\ myna-hud\ * | *\ myna-hud:myna-hud\ *)
                ssh "$HOST" "bash $SRC/dev/lab/noble-hud-builder.sh $ROOT $NAME" ;;
        esac ;;
esac

phase "run on $TARGETS"
rc=0
ssh "$HOST" "LAB_PROBE_TIMEOUT=${LAB_PROBE_TIMEOUT:-300} bash $ROOT/run/$NAME/on-host.sh $ROOT $NAME $SNAP '$KEEP' $(basename "$PROBE") $TARGETS" || rc=$?

mkdir -p "$OUT"
rsync -a --delete "$HOST:$ROOT/run/$NAME/out/" "$OUT/"
phase "done (rc=$rc): $OUT"
exit $rc
