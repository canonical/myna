#!/usr/bin/env bash
# shellcheck disable=SC2317,SC2329  # cleanup runs from traps
# The snapless lane: Myna installed with `make install` into a desktop VM that
# has no snapd, models fetched by `myna-models`, and the suites in
# native/suites/ run against it. It starts from the provisioned `rig` snapshot
# every other lane uses (no per-run provisioning), so the image is the same
# one; what differs is what the run puts into a copy of it.
#
# Usage: native/run.sh --release noble|resolute|stonking [--desktop gnome|xubuntu|kde]
#                      --bin DIR|--debs DIR [--models CACHE] [--uv PATH] [SUITE ...]
#   --bin DIR      the release binaries `make install` installs (myna,
#                  myna-desktop, myna-hud, myna-captions, myna-config,
#                  myna-text, myna-piper, myna-diarization, myna-hud-host),
#                  built on the oldest glibc, as the snap lanes' are
#   --debs DIR     instead of --bin: the native packages (myna_*.deb of
#                  myna-native-deb/, and myna-config's), installed with apt in
#                  place of `make install`; their suites are named debs-*
#   --models DIR   the content-addressed blob cache the fetcher fills and
#                  reads (default .run/native-models); the run fetches into
#                  it what the lane's models need, then pushes the blobs, so
#                  the VM downloads nothing (CI caches this directory)
#   --uv PATH      the static uv the venvs are built with (default: uv on PATH)
# E2E_NATIVE_FAMILIES (default "whisper fake") picks the speech venvs.
# E2E_NATIVE_MODELS names the models the VM gets (default: native/models).
# E2E_NATIVE_VM names the provisioned VM when it is not vm_name's.
# E2E_NATIVE_PREP: see PREP below. E2E_RUN_SUFFIX, E2E_VM_MEMORY, E2E_VM_CPUS and
# E2E_SUITE_TIMEOUT are run-suite.sh's. A suite headed `# desktops: D...` runs on those only and is listed as
# not run elsewhere; one headed `# requires: VAR...` needs each set, and
# `# opt-in` lists it as not run when one is not (never as a pass).
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=e2e-tests/vm/lib.sh
source "$HERE/../vm/lib.sh"
REPO=$(git -C "$HERE" rev-parse --show-toplevel)

REL='' BIN='' DEBS='' MODELS_CACHE=$RUN_DIR/native-models UV=$(command -v uv || true) SUITES=() NAMED=''
while [ $# -gt 0 ]; do
    case $1 in
        --release) REL=$2; shift 2 ;;
        --desktop) E2E_DESKTOP=$2; shift 2 ;;
        --bin) BIN=$2; shift 2 ;;
        --debs) DEBS=$2; shift 2 ;;
        --models) MODELS_CACHE=$2; shift 2 ;;
        --uv) UV=$2; shift 2 ;;
        -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d;s/^# \{0,1\}//'; exit 0 ;;
        *) SUITES+=("$1"); shift ;;
    esac
done
check_release "$REL"
check_desktop
if [ -n "$DEBS" ]; then
    compgen -G "$DEBS/*.deb" >/dev/null || { echo "--debs DIR: no .deb in it" >&2; exit 2; }
else
    [ -d "$BIN" ] || { echo "--bin DIR (or --debs DIR): the built binaries" >&2; exit 2; }
    [ -x "$UV" ] || { echo "no uv: --uv PATH" >&2; exit 2; }
fi
VM=${E2E_NATIVE_VM:-$(vm_name "$REL")}
TAG=native-$E2E_DESKTOP-$REL
RUN_SUFFIX=${E2E_RUN_SUFFIX:--$$}
# E2E_NATIVE_PREP=NAME keeps the prepared machine under that name and reuses
# it while it exists, so a suite under development skips the install.
KEEP=${E2E_NATIVE_PREP:-}
PREP=${KEEP:-$VM-nprep$RUN_SUFFIX}
RUN=$VM-nrun$RUN_SUFFIX
# What the lane installs (native/models): a speech model and a voice, the
# smallest of each.
MODELS=${E2E_NATIVE_MODELS:-$(tr '\n' ' ' < "$HERE/models${DEBS:+-debs}")}
export E2E_NATIVE_FAMILIES=${E2E_NATIVE_FAMILIES:-whisper fake}
E2E_SUITE_TIMEOUT=${E2E_SUITE_TIMEOUT:-2400}
[ ${#SUITES[@]} = 0 ] || NAMED=1
if [ ${#SUITES[@]} = 0 ]; then
    for f in "$HERE"/suites/*.sh; do
        # The debs-* suites are for --debs, the others for --bin.
        case $(basename "$f") in debs-*) [ -n "$DEBS" ] || continue ;; *) [ -z "$DEBS" ] || continue ;; esac
        SUITES+=("$(basename "$f" .sh)")
    done
fi

cleanup() {
    lxc delete --force "$RUN" >/dev/null 2>&1 || true
    [ -n "$KEEP" ] || lxc delete --force "$PREP" >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM

snapshots "$VM" | grep -qx rig \
    || { echo "$VM lacks snapshot rig; run vm/provision.sh --release $REL --desktop $E2E_DESKTOP" >&2; exit 1; }

stamp_lines() {
    local TZ=UTC line
    export TZ
    while IFS= read -r line || [ -n "$line" ]; do
        printf '%s\n' "$line"
        printf '%(%FT%TZ)T %s\n' -1 "$line" >> "$1"
    done
}

# A copy of SOURCE booted to its desktop.
boot_copy() {
    lxc delete --force "$2" 2>/dev/null || true
    lxc copy "$1" "$2" -c limits.cpu="$E2E_VM_CPUS" -c limits.memory="$E2E_VM_MEMORY"
    lxc start "$2"
    local started=$EPOCHSECONDS _
    for _ in $(seq 225); do
        if on_vm "$2" "$(session_up)" >/dev/null 2>&1; then
            on_vm "$2" 'timeout 30 systemctl --user is-system-running --wait' >/dev/null 2>&1 || true
            echo "== $2 ready in $((EPOCHSECONDS - started))s"
            return 0
        fi
        sleep 2
    done
    echo "$2: session never settled" >&2
    return 1
}

# The tree, the binaries, uv and the blobs go into a copy of `rig`, which
# loses its snapd, gets what an install needs and what `make install`
# produces, and the models. Stopped as $PREP/prepared: every suite boots a
# copy of that, so no suite sees another's state.
prepare() {
    local started=$EPOCHSECONDS proxy
    echo "== prepare: $VM/rig, snapd purged, $([ -n "$DEBS" ] && echo the packages || echo make install), models"
    boot_copy "$VM/rig" "$PREP"
    proxy=$(apt_proxy)
    mkdir -p "$RUN_DIR/artifacts"
    if [ -n "$DEBS" ]; then
        lxc exec "$PREP" -- mkdir -p /root/debs
        find "$DEBS" -maxdepth 1 -name '*.deb' -printf '%f\0' | tar -C "$DEBS" --null -T - -c | lxc exec "$PREP" -- tar -x -C /root/debs
        lxc file push --mode 0755 "$HERE/guest-install-debs.sh" "$PREP/root/guest-install.sh"
        lxc exec "$PREP" --env APT_PROXY="$proxy" -- /root/guest-install.sh \
            2>&1 | tee "$RUN_DIR/artifacts/prepare-$TAG.log" | tail -n 16
    else
        lxc exec "$PREP" -- mkdir -p /root/src /root/bin
        git -C "$REPO" archive HEAD | lxc exec "$PREP" -- tar -x -C /root/src
        tar -C "$BIN" -c . | lxc exec "$PREP" -- tar -x -C /root/bin
        lxc file push --mode 0755 "$UV" "$PREP/usr/local/bin/uv"
        lxc file push --mode 0755 "$HERE/guest-install.sh" "$PREP/root/guest-install.sh"
        lxc exec "$PREP" --env APT_PROXY="$proxy" --env E2E_NATIVE_FAMILIES="$E2E_NATIVE_FAMILIES" \
            --env MYNA_VERSION="$(MYNA_VERSION_STRICT=${MYNA_VERSION_STRICT:-} "$REPO/dev/version.sh")" \
            -- /root/guest-install.sh 2>&1 | tee "$RUN_DIR/artifacts/prepare-$TAG.log" | tail -n 12
    fi
    if [ -n "${MODELS// /}" ]; then
        # The fetcher reads its blobs from the user's cache.
        on_vm "$PREP" 'mkdir -p .cache/myna/models/blobs'
        tar -C "$MODELS_CACHE" -c . | lxc exec "$PREP" -- tar -x -C /home/ubuntu/.cache/myna/models/blobs --no-same-owner
        lxc exec "$PREP" -- chown -R ubuntu:ubuntu /home/ubuntu/.cache
        # shellcheck disable=SC2086 # the ids are words
        on_vm "$PREP" "myna-models install $MODELS"
    fi
    # Reboot into a session that never knew snapd: stale snap user units and
    # sockets of the image's session are gone with it.
    stop_vm "$PREP"
    lxc snapshot "$PREP" prepared
    "$REPO/dev/timed.sh" --record "native prepare $TAG" "$((EPOCHSECONDS - started))" 0
    echo "== prepare: done in $((EPOCHSECONDS - started))s"
}

summary() { [ -z "${GITHUB_STEP_SUMMARY:-}" ] || echo "- $TAG: $1" >> "$GITHUB_STEP_SUMMARY"; }

# Whether suite file $1 is for this desktop, and has its inputs.
for_desktop() {
    local desktops
    read -ra desktops <<< "$(sed -n 's/^# desktops: //p' "$1")"
    [ ${#desktops[@]} = 0 ] || [[ " ${desktops[*]} " == *" $E2E_DESKTOP "* ]]
}
has_inputs() {
    local required need
    read -ra required <<< "$(sed -n 's/^# requires: //p' "$1")"
    for need in "${required[@]}"; do [ -n "${!need:-}" ] || return 1; done
}

run_suite() {
    local line SUITE=$1 FILE=$HERE/suites/$1.sh art=$RUN_DIR/artifacts/$TAG-$1 src=0 started=$EPOCHSECONDS tool tools=() sampler
    rm -rf "$art"; mkdir -p "$art"
    boot_copy "$PREP/prepared" "$RUN"
    on_vm "$RUN" 'mkdir -p myna-shot/out && echo myna-desktop.service > myna-shot/unit'
    for tool in "$HERE"/../tools/*; do [ ! -f "$tool" ] || tools+=("$tool"); done
    lxc file push --uid 1000 --gid 1000 --mode 0755 "${tools[@]}" "$RUN/home/ubuntu/myna-shot/"
    [ "$E2E_DESKTOP" != gnome ] || lxc exec "$RUN" -- /home/ubuntu/myna-shot/cores.sh arm || true
    lxc exec "$RUN" -- setsid -f /home/ubuntu/myna-shot/cpu-sample.sh /home/ubuntu/myna-shot/out/cpu-guest.log
    "$HERE"/../tools/cpu-sample.sh "$art/cpu-host.log" $$ & sampler=$!
    VM=$RUN REL=$REL DESKTOP=$E2E_DESKTOP timeout -k 30 "$E2E_SUITE_TIMEOUT" bash "$FILE" 2>&1 \
        | stamp_lines "$art/suite.log" || src=$?
    if [ "$src" = 124 ] || [ "$src" = 137 ]; then
        echo "FAIL: $SUITE still ran after ${E2E_SUITE_TIMEOUT}s and was stopped" | stamp_lines "$art/suite.log"
    fi
    kill "$sampler" 2>/dev/null || true
    [ "$E2E_DESKTOP" != gnome ] \
        || lxc exec "$RUN" -- /home/ubuntu/myna-shot/cores.sh harvest /home/ubuntu/myna-shot/out/cores \
        | stamp_lines "$art/suite.log" || true
    lxc file pull -r "$RUN/home/ubuntu/myna-shot/out" "$art/" || true
    # A press the suite had to repeat is no pass to hide: it stays in the log.
    if [ -s "$art/out/press-retries.log" ]; then
        while IFS= read -r line; do
            echo "note: $SUITE: press retried: $line" | stamp_lines "$art/suite.log"
        done < "$art/out/press-retries.log"
    fi
    lxc exec "$RUN" -- journalctl -b --no-pager -o short-precise > "$art/journal.log" || true
    lxc delete --force "$RUN"
    "$REPO/dev/timed.sh" --record "native suite $SUITE $TAG" "$((EPOCHSECONDS - started))" "$src"
    echo "== $SUITE: done rc=$src in $((EPOCHSECONDS - started))s"
    return "$src"
}

rc=0 ran=0 todo=()
for s in "${SUITES[@]}"; do
    FILE=$HERE/suites/$s.sh
    [ -f "$FILE" ] || { echo "no suite $s" >&2; exit 2; }
    if ! for_desktop "$FILE"; then
        echo "== $s: not run on $E2E_DESKTOP"
        summary "native suite \`$s\` not run on $E2E_DESKTOP"
    elif grep -qx '# opt-in' "$FILE" && [ -z "$NAMED" ]; then
        echo "== $s: not run, opt-in"
        summary "native suite \`$s\` not run, opt-in"
    elif has_inputs "$FILE"; then
        todo+=("$s")
    else
        echo "== $s: SKIPPED, an input it requires is not set; the run fails"
        summary "native suite \`$s\` SKIPPED"
        rc=1
    fi
done
if [ ${#todo[@]} != 0 ]; then
    if [ -n "$KEEP" ] && snapshots "$PREP" 2>/dev/null | grep -qx prepared; then
        echo "== prepare: reusing $PREP"
    else
        [ -z "${MODELS// /}" ] || DEBS=$DEBS E2E_NATIVE_MODELS=$MODELS "$HERE/fetch-models.sh" "$MODELS_CACHE"
        prepare
    fi
    for s in "${todo[@]}"; do
        ran=$((ran + 1))
        run_suite "$s" || rc=1
    done
fi
if [ "$ran" = 0 ]; then
    echo "== no native suite ran on $TAG"
    summary "NO NATIVE SUITE RAN"
    rc=1
fi
echo "== artifacts in $RUN_DIR/artifacts"
exit $rc
