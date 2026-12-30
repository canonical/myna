#!/bin/bash
# An A/B of two git refs on one lab machine, run as root from a checkout:
# builds each ref's release client, then alternates dev/perf_gate.py runs of
# the chosen journeys, A B A B (AB_ROUNDS pairs), measure only, and has
# dev/ab_report.py say which metrics moved beyond the runs' own noise. The
# server code of each run is the ref's own (perf_gate --tree); the Python
# dependencies are this checkout's, so a ref that changes the lock is
# measured on this one. One machine, one suite per job: the Intel queue is a
# single machine, and two measurements never share one.
#
#   AB_A, AB_B      the refs (branch, tag or sha, fetched from origin)
#   AB_JOURNEYS     comma separated gate journeys, default dictation-streaming
#   AB_ROUNDS       pairs, default 2
#   LAB_GUARD       none: no language guard detector, so none is measured
#   AB_GUARD        "A,B": the guard of each side, none or export (default both
#                   LAB_GUARD): the same ref twice with "none,export" measures
#                   what the guard costs on this machine
set -eux
HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
# shellcheck source=tests/testflinger/measure-lib.sh
. "$HERE/measure-lib.sh"

: "${AB_A:?AB_A names the baseline ref}" "${AB_B:?AB_B names the ref under test}"
JOURNEYS=${AB_JOURNEYS:-dictation-streaming}
ROUNDS=${AB_ROUNDS:-2}
lab_machine
measure_setup
measure_model parakeet >/dev/null
lab_governor

# A tree per ref, beside the harness checkout, at the commit the ref names.
WORK="$LAB_HOME/ab"
as_lab_user rm -rf "$WORK"
as_lab_user mkdir -p "$WORK"
for side in A B; do
    ref=AB_$side
    as_lab_user git -C "$REPO_DIR" fetch -q origin "${!ref}"
    as_lab_user git -C "$REPO_DIR" worktree add -q --detach "$WORK/$side" FETCH_HEAD
    echo "$side: ${!ref} = $(git -C "$WORK/$side" rev-parse HEAD)" | tee -a "$HERE/out/refs.out"
    measure_build "$WORK/$side" "$WORK/bin-$side"
done

# The detector as each side's tree ships it: the shared export, plus the
# language probe the tree carries beside it (the snap's layout), if any.
# shellcheck disable=SC2034 # read through ${!mode}
IFS=, read -r GUARD_A GUARD_B <<<"${AB_GUARD:-${LAB_GUARD:-export},${LAB_GUARD:-export}}"
guard_for() { # side
    local det="$LAB_HOME/.cache/myna/models/whisper-base-lid-onnx" dir="$WORK/guard-$1"
    local mode=GUARD_$1
    [ "${!mode}" = none ] && { echo none; return; }
    as_lab_user mkdir -p "$dir"
    for f in "$det"/*; do as_lab_user ln -sf "$f" "$dir"/; done
    if [ -f "$WORK/$1/dev/language-detector/language-probe.json" ]; then
        as_lab_user cp "$WORK/$1/dev/language-detector/language-probe.json" "$dir/"
    fi
    echo "$dir"
}

cd "$REPO_DIR"
gate_run() { # side label
    local rc=0
    for _ in 1 2 3; do
        as_lab_user uv run --project server --isolated --no-dev --extra parakeet --extra benchmarker \
            python dev/perf_gate.py --tree "$WORK/$1" --bin-dir "$WORK/bin-$1" \
            --journeys "$JOURNEYS" --no-baseline-check --label "$2" \
            --corpus corpus/perf-src --metrics-out "$HERE/out/ab-$2.json" \
            --guard-model "$(guard_for "$1")" \
            2>&1 | tee -a "$HERE/out/ab-$2.out"
        rc=${PIPESTATUS[0]}
        # 3 is the gate refusing an unfit machine (load, governor): a moment may fix it.
        [ "$rc" = 3 ] || break
        sleep 60
    done
    return "$rc"
}

rc=0
for n in $(seq "$ROUNDS"); do
    gate_run A "A$n" || rc=1
    gate_run B "B$n" || rc=1
done
# pipefail: the report's verdict, not tee's, is the group's.
set -o pipefail
{ echo "gate ab: ${AB_A} (A) against ${AB_B} (B), $ROUNDS pairs of $JOURNEYS"; python3 -I "$REPO_DIR/dev/ab_report.py" "$HERE/out"; } 2>&1 | tee "$HERE/out/ab-report.out" || rc=1
exit "$rc"
