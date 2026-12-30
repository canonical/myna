#!/usr/bin/env bash
# shellcheck disable=SC2317  # cleanup runs from traps
# Run e2e suites against a provisioned VM: per suite, boot a throwaway copy
# of the snapshot it declares (a `# snapshot: NAME` header), push the binary
# and tools, run it, pull artifacts. Local runs and CI share this entry point.
#
# Usage: run-suite.sh --release noble|resolute|stonking [--desktop gnome|xubuntu|kde] [--binary PATH | --build-only] [--shard N] [SUITE ...]
#   --shard N      run the suites headed `# shard: N` (1 to E2E_SHARDS, 3), the
#                  slice of the set one CI job takes; every suite must name its
#                  shard, so none can fall between jobs. With no SUITE.
#   --list         with --shard N: print the suites it would run, and stop
#                  (tools/test_shards.py checks every header this way)
#   --build-only   build the binaries into .run/ and stop (run-matrix.sh builds
#                  once and passes the result to every target as --binary)
#   --desktop D    the desktop VM to use (default $E2E_DESKTOP, else gnome)
#   --binary PATH  test this myna-config instead of building one in the
#                  myna-noble workshop
# E2E_VM_MEMORY=4GiB sizes the guest (default 6GiB, what CI gives it);
# E2E_VM_CPUS its vCPUs (default 3).
# E2E_MYNA_SNAP=PATH installs that myna snap (`make snap-myna`) over the
# store's edge one in each run, keeping its connections (not on a machine
# that has none yet, nor for a suite headed `# myna: store`).
# E2E_SUITE_TIMEOUT=SECONDS stops a suite that runs longer (default 2400; the
# longest took 18 minutes in a nightly), so one hung step leaves the shard's
# other suites their time. A long soak raises it.
# E2E_SNAP_FLAVOUR=edge|ppa is the snap-channels flavour the binary is built
# with, the channel every install through Settings takes (default edge:
# latest/edge/main, the snaps main publishes; a release tag's run says ppa,
# latest/edge, where the tag publishes). Pass the same with --binary.
# E2E_CHANNEL_IS_COMMIT=1 says that channel holds this commit's myna (CI on
# main and tags), so onboarding ends on matching versions.
# E2E_RUN_SUFFIX=-x names the VM copy <vm>-run-x (default -PID of the runner),
# so concurrent runs share a host without deleting each other's copy.
# E2E_BACKEND_CHANNEL=latest/edge/main refreshes every backend snap the VM has
# (parakeet, whisper, funasr, nemotron, indicconformer, text, translation) to
# that channel before the suites, so they test the backends the commit
# published (snaps.yml) rather than the image's older edge revisions. Not for
# a suite headed `# myna: store` (the upgrade suite refreshes on its own).
# The sideloads below go over it. This setup is done once per snapshot
# when two or more suites start from it (prepare(), below).
# E2E_PARAKEET_SNAP=PATH installs that build over the VM's myna-parakeet,
# with E2E_PARAKEET_COMP="PATH..." (space-separated .comp files) supplying
# every component the VM had installed: a sideload keeps none and
# snapd puts no store component on it. A component missing there fails the
# run. Connections stay; a plug the build adds gets what the store grants.
# E2E_WHISPER_, E2E_FUNASR_, E2E_NEMOTRON_ and E2E_INDICCONFORMER_SNAP/COMP do
# the same for those, when the VM has them (CI: a pull request's own builds).
# E2E_FUNASR_SNAP=PATH (and E2E_FUNASR_COMP=PATH for its model-sensevoice
# component) is what `backend-switch-connected` sideloads beside the models
# the snapshot has; the suite is skipped without it.
# E2E_DIARIZATION_SNAP=PATH (and E2E_DIARIZATION_COMP=PATH for its
# model-nemotron-3-diarization-int8 component) installs myna-diarization,
# for a suite headed `# diarization: sideload` (the images carry none). The
# suite connects it. E2E_DIARIZATION_CHANNEL=latest/edge/main installs them from
# the store instead, to prove what a person gets; either variable satisfies
# the suite (a `# requires:` word may be `A|B`).
# E2E_PIPER_DIR=DIR holds a local pack of myna-piper (the .snap and its
# .comp files) for the suites that read aloud, in place of the store's edge.
# E2E_MYNA_DEB=PATH names the myna-config deb for the suites that `# requires:`
# it (`setups` installs it with its dependencies).
# E2E_CHARLIE_DIR=DIR holds the charlie-evals corpus (dev/charlie_evals.py)
# for the suite of that name. Off CI it defaults to $MYNA_CHARLIE_EVALS, else
# ~/myna-charlie-evals, when that holds a corpus: recordings of a person,
# which never go to a CI runner.
# E2E_LATE_INPUTS=PROGRAM names a program that prints NAME=VALUE lines, the
# variables above for builds that are not ready when the run starts (CI: the
# branch's backend builds, ci-late.sh). It runs once, before the first suite
# that starts from a machine with myna on it, which waits for it; suites
# headed `# snapshot: bare` or `# myna: store` run first and need nothing from
# it. A failure fails the run.
# E2E_COVERAGE=1 builds the binaries with coverage instrumentation, and
# after the run writes what the suites executed to
# client/target/coverage/e2e-<tag>.cobertura.xml for dev/patch_cov.py. With
# --binary (CI: the config-binary job built it so) the profiles stay in
# artifacts/<tag>-<suite>/out/prof for whoever holds the objects, the snap's
# binaries included (tools/cov-snap.sh).
# A suite headed `# requires: VAR...` needs every VAR set: without one it is
# SKIPPED, listed in the job summary, and the run fails. Two headers declare a
# suite that is rightly left out, listed there as not run: `# opt-in` (unless
# the suite is named) and `# desktops: D...` (on any other desktop). A run in
# which no suite ran fails too, unless it is a shard whose suites are all for
# other desktops.
# Suites live in suites/; none given runs them all. The build also yields
# myna-hud-host (the Xfce HUD supervisor, which the dictation suite starts the
# way the deb's autostart entry does); it is pushed from beside --binary.
# Screenshots a suite takes under shots/<suite>/<NN>-<checkpoint>.png are
# collected in artifacts/screenshots-<tag>/<suite>/ (artifacts/<tag>-<suite>/
# out/ keeps everything else), so runs of other desktops from the same
# checkout never share a folder. CI, one checkout a job, collects them in
# artifacts/screenshots/, which its upload takes. E2E_SHOTS_DIR=DIR collects
# them in DIR instead.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=e2e-tests/vm/lib.sh
source "$HERE/vm/lib.sh"

REL='' BINARY='' BUILD_ONLY='' SHARD='' SUITES=() NAMED=''
if [ -z "${E2E_CHARLIE_DIR:-}" ] && [ -z "${GITHUB_ACTIONS:-}" ]; then
    charlie=${MYNA_CHARLIE_EVALS:-$HOME/myna-charlie-evals}
    [ ! -f "$charlie/manifest.json" ] || export E2E_CHARLIE_DIR=$charlie
fi
E2E_SHARDS=32
while [ $# -gt 0 ]; do
    case $1 in
        --release) REL=$2; shift 2 ;;
        --desktop) E2E_DESKTOP=$2; shift 2 ;;
        --binary) BINARY=$2; shift 2 ;;
        --build-only) BUILD_ONLY=1; shift ;;
        --shard) SHARD=$2; shift 2 ;;
        --list) LIST=1; shift ;;
        -h|--help) sed -n '2,77p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) SUITES+=("$1"); shift ;;
    esac
done
check_release "$REL"
check_desktop
VM=$(vm_name "$REL")
if [ -n "$SHARD" ] && [ ${#SUITES[@]} != 0 ]; then
    echo "--shard selects the suites; name none" >&2; exit 2
fi
[ ${#SUITES[@]} = 0 ] || NAMED=1
if [ ${#SUITES[@]} = 0 ]; then
    for f in "$HERE"/suites/*.sh; do
        [ "${f##*/}" = lib.sh ] || SUITES+=("$(basename "$f" .sh)")
    done
    if [ -n "$SHARD" ]; then
        # Every suite names a shard in range, or one would run in no job.
        ALL=("${SUITES[@]}") SUITES=()
        for s in "${ALL[@]}"; do
            n=$(sed -n 's/^# shard: //p' "$HERE/suites/$s.sh")
            case $n in [1-9]|[1-9][0-9]) [ "$n" -le "$E2E_SHARDS" ] ;; *) false ;; esac \
                || { echo "suite $s needs a '# shard: N' header, N in 1..$E2E_SHARDS (has '$n')" >&2; exit 2; }
            [ "$n" != "$SHARD" ] || SUITES+=("$s")
        done
    fi
fi
[ -z "${LIST:-}" ] || { printf '%s\n' "${SUITES[@]}"; exit 0; }
# Artifacts of the GNOME runs keep their release-only names.
TAG=$REL; [ "$E2E_DESKTOP" = gnome ] || TAG=$E2E_DESKTOP-$REL
SHOTS_DIR=${E2E_SHOTS_DIR:-$RUN_DIR/artifacts/screenshots-$TAG}
[ -z "${GITHUB_ACTIONS:-}" ] || SHOTS_DIR=${E2E_SHOTS_DIR:-$RUN_DIR/artifacts/screenshots}
export E2E_SNAP_FLAVOUR=${E2E_SNAP_FLAVOUR:-edge}
REPO=$(git -C "$HERE" rev-parse --show-toplevel)
MYNA_CHANNEL=$(awk -v f="$E2E_SNAP_FLAVOUR" '$1 == f {print $2}' "$REPO/client/myna-control/data/snap-channels")
[ -n "$MYNA_CHANNEL" ] || { echo "data/snap-channels has no $E2E_SNAP_FLAVOUR flavour" >&2; exit 2; }

# However this ends, the suite's copy and the set-up snapshots go (a killed
# run left them running).
STAGED='' sampler='' PREPS=()
# The run's VM copy is its own: concurrent runners never delete each other's.
RUN_SUFFIX=${E2E_RUN_SUFFIX:--$$}
# shellcheck disable=SC2329 # runs on exit
cleanup() {
    local p
    [ -z "$sampler" ] || kill "$sampler" 2>/dev/null
    for p in "$VM-run$RUN_SUFFIX" "${PREPS[@]}"; do lxc delete --force "$p" >/dev/null 2>&1 || true; done
    [ -z "$STAGED" ] || rm -f "$REPO/client/.version"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# A --binary built with E2E_COVERAGE (the config-binary job) keeps its
# profiles in artifacts/ and leaves the export to whoever holds the objects.
PREBUILT=$BINARY
if [ -z "$BINARY" ]; then
    # The binary is built once on the GTK 4.14/adw 1.5 floor and runs on every
    # series. A worktree's .git does not resolve inside the workshop, so the
    # version is staged the way snap packaging does it, from the history:
    # Settings compares it with the myna snap's.
    echo "== building myna-config in myna-noble"
    version=$(MYNA_VERSION_STRICT=1 "$REPO/dev/version.sh") || exit 1
    echo "$version" > "$REPO/client/.version"
    STAGED=1
    echo "== myna-config $version, installing from the $E2E_SNAP_FLAVOUR flavour's channel"
    # Instrumented builds keep their own target dir. Counter relocation is
    # what lets continuous mode (%c in LLVM_PROFILE_FILE, lib.sh) write
    # profiles as the app runs: a suite that kills the app still counts.
    TARGET=target ENV="MYNA_SNAP_FLAVOUR=$E2E_SNAP_FLAVOUR"
    if [ -n "${E2E_COVERAGE:-}" ]; then
        TARGET=target-cov
        ENV="$ENV RUSTFLAGS=\"-C instrument-coverage -C llvm-args=-runtime-counter-relocation\""
    fi
    # shellcheck disable=SC2016 # expands in the workshop
    (cd "$REPO" && workshop exec myna-noble -- bash -c \
        "export CARGO_TARGET_DIR=\$HOME/$TARGET $ENV; cd /project/client && cargo build --release -q -p myna-config --bin myna-config --bin myna-hud-host")
    BINARY=$RUN_DIR/myna-config
    mkdir -p "$RUN_DIR"
    for bin in myna-config myna-hud-host; do
        (cd "$REPO" && workshop exec myna-noble -- cat "/home/workshop/$TARGET/release/$bin") > "$RUN_DIR/$bin"
    done
    # The snap's own binaries, so the daemon is measured too (cov-snap.sh).
    if [ -n "${E2E_COVERAGE:-}" ]; then
        # shellcheck disable=SC2016 # expands in the workshop
        (cd "$REPO" && workshop exec myna-noble -- bash -c \
            "export CARGO_TARGET_DIR=\$HOME/$TARGET $ENV; cd /project/client && cargo build --release -q --bins -p myna-desktop -p myna-cli")
        # Its merge tool, so a shard keeps one profdata per suite, not every
        # process's dump (each daemon start writes 5 MB): see below.
        # It finds libLLVM beside itself (rpath $ORIGIN/../lib).
        rm -rf "$RUN_DIR/llvm"
        mkdir -p "$RUN_DIR/llvm"
        # shellcheck disable=SC2016 # expands in the workshop
        (cd "$REPO" && workshop exec myna-noble -- bash -c 'cd "$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n "s/^host: //p")" && tar c bin/llvm-profdata lib/libLLVM.so.*') | tar x -C "$RUN_DIR/llvm"
        mkdir -p "$RUN_DIR/snapbins"
        for bin in myna-desktop myna; do
            (cd "$REPO" && workshop exec myna-noble -- cat "/home/workshop/$TARGET/release/$bin") > "$RUN_DIR/snapbins/$bin"
        done
    fi
fi
[ -z "$BUILD_ONLY" ] || exit 0
# The tree's myna snap with the instrumented daemon and CLI in it:
# they write profiles under their snap's common dir.
cov_myna_snap() {
    [ -n "${E2E_COVERAGE:-}" ] && [ -n "${E2E_MYNA_SNAP:-}" ] && [ -d "$(dirname "$BINARY")/snapbins" ] || return 0
    [ "$E2E_MYNA_SNAP" != "$RUN_DIR/myna-cov.snap" ] || return 0
    "$HERE/tools/cov-snap.sh" "$E2E_MYNA_SNAP" "$(dirname "$BINARY")/snapbins" "$RUN_DIR/myna-cov.snap" || exit 1
    export E2E_MYNA_SNAP=$RUN_DIR/myna-cov.snap
}
cov_myna_snap

# Passes stdin through, and keeps it in FILE with the UTC time each line came,
# which is what inconclusive.py lays against the guest's lost audio.
stamp_lines() {
    local TZ=UTC line
    export TZ
    while IFS= read -r line || [ -n "$line" ]; do
        printf '%s\n' "$line"
        printf '%(%FT%TZ)T %s\n' -1 "$line" >> "$1"
    done
}

# Refreshes the backend snaps the VM has to CHANNEL (an explicit refresh
# passes the hold) and lists what each runs. A channel lacking one fails the
# run: the caller only names a channel snaps.yml published.
# The sideloaded build of backend $1 (E2E_<NAME>_SNAP), empty when none.
sideload_var() { local v=E2E_${1#myna-}_SNAP; v=${v^^}; echo "${!v:-}"; }
refresh_backends() {
    local vm=$1 channel=$2 s todo=()
    for s in myna-parakeet myna-whisper myna-funasr myna-nemotron myna-indicconformer myna-text myna-translation; do
        # A build sideloaded over it replaces whatever the refresh fetches.
        if [ -n "$(sideload_var "$s")" ]; then continue; fi
        if lxc exec "$vm" -- snap list "$s" >/dev/null 2>&1; then todo+=("$s"); fi
    done
    [ ${#todo[@]} != 0 ] || return 0
    # Each snapshot's copy fetches the same revisions: seed what an earlier
    # one fetched (myna-whisper took 150 s over chug's link, 7 s seeded).
    SNAPD_CACHE=$BACKEND_CACHE snapd_cache_seed "$vm"
    for s in "${todo[@]}"; do
        echo "== $SUITE: $s -> $channel"
        refresh_one "$vm" "$channel" "$s"
    done
    wait_snapd_idle "$vm"
    backend_cache_save "$vm"
}
# What the refresh fetched that the host does not hold yet: pulling the whole
# cache back (1 GB seeded from the store-inputs job) took 46 s for nothing.
backend_cache_save() {
    local name new=0
    mkdir -p "$BACKEND_CACHE"
    for name in $(lxc exec "$1" -- ls /var/lib/snapd/cache </dev/null); do
        [ ! -e "$BACKEND_CACHE/$name" ] || continue
        lxc file pull "$1/var/lib/snapd/cache/$name" "$BACKEND_CACHE/$name"
        new=$((new + 1))
    done
    echo "== snapd cache: $new new blobs saved, $(find "$BACKEND_CACHE" -type f | wc -l) in all"
}
# Kept across local runs, which mostly test the same revisions; a blob
# three days old is likely superseded. E2E_BACKEND_CACHE: the lab's, which
# dev/lab/seed-cache.sh fills and prunes.
BACKEND_CACHE=${E2E_BACKEND_CACHE:-$RUN_DIR/backend-cache}
[ -n "${E2E_BACKEND_CACHE:-}" ] || find "$BACKEND_CACHE" -type f -mtime +3 -delete 2>/dev/null || true

# What snapd says when the store or the way to it failed, not the request:
# run 49015197975 lost a whole shard to one "unable to contact snap store".
STORE_DOWN='unable to contact snap store|timeout|timed out|connection (reset|refused)|no such host|temporary failure|tls handshake|too many requests|status( code)?:? *5[0-9][0-9]|(internal server error|bad gateway|service unavailable)'
REFRESH_TRIES=4 REFRESH_PAUSE=60

# refresh_one VM CHANNEL SNAP: a store or network failure is tried again,
# REFRESH_TRIES times REFRESH_PAUSE s apart; any other fails at once.
refresh_one() {
    local try out
    for try in $(seq "$REFRESH_TRIES"); do
        if out=$(lxc exec "$1" -- snap refresh --channel="$2" "$3" 2>&1); then
            echo "$out"
            return 0
        fi
        echo "$out"
        grep -qiE "$STORE_DOWN" <<< "$out" || return 1
        [ "$try" -lt "$REFRESH_TRIES" ] || break
        echo "== $SUITE: STORE: refreshing $3 failed on the store ($try of $REFRESH_TRIES), again in ${REFRESH_PAUSE}s"
        [ -z "${GITHUB_ACTIONS:-}" ] || echo "::warning title=e2e $TAG store::refreshing $3 failed on the store, try $try of $REFRESH_TRIES: $(tail -1 <<< "$out")"
        sleep "$REFRESH_PAUSE"
        wait_snapd_idle "$1"
    done
    echo "== $SUITE: STORE: refreshing $3 failed on the store $REFRESH_TRIES times; the run fails"
    [ -z "${GITHUB_ACTIONS:-}" ] || echo "::error title=e2e $TAG store::refreshing $3 failed on the store $REFRESH_TRIES times: $(tail -1 <<< "$out")"
    summary "refreshing $3 to $2 FAILED: the store was unreachable $REFRESH_TRIES times"
    return 1
}

# What the suite in $vm tests: each backend's revision and channel, once each
# in the job summary. A bare snapshot has no snaps yet: nothing to list.
declare -A NOTED=()
note_backends() {
    local vm=$1 name version rev tracking
    lxc exec "$vm" -- snap list 2>/dev/null | grep '^myna' > "$ARTIFACTS/snaps.txt" || true
    cat "$ARTIFACTS/snaps.txt"
    while read -r name version rev _; do
        if [ "$name" = myna ] || [ -n "${NOTED[$name $rev]:-}" ]; then continue; fi
        NOTED[$name $rev]=1
        # snap list truncates a branch channel.
        tracking=$(lxc exec "$vm" -- snap info "$name" </dev/null 2>/dev/null | sed -n 's/^tracking: *//p')
        summary "backend $name $rev (${tracking:-sideloaded $version})"
    done < "$ARTIFACTS/snaps.txt"
}

# What the store grants these snaps beyond what snapd auto-connects for
# anyone; a sideload gets neither, so a plug the build adds is connected here.
STORE_GRANTS="hardware-observe system-observe"

# sideload_backend VM NAME SNAP "COMP..." [fresh]: SNAP over the VM's NAME (when
# it has one), with each component that install had, taken from COMP. A sideload
# over an install is a refresh, which runs post-refresh and never the install
# hook; `fresh` removes the snap first, with its configuration, so the build's
# install hook runs as a person's first install does, and connects it again.
sideload_backend() {
    local vm=$1 name=$2 snap=$3 comps=$4 fresh=${5:-} c f x plug iface files=() share links=''
    lxc exec "$vm" -- snap list "$name" >/dev/null 2>&1 || return 0
    # The files go in as a read-only shared directory, not pushed through
    # LXD's API: 45 s for parakeet's 730 MB component on a runner.
    share=$(mktemp -d "$RUN_DIR/share.XXXXXX")
    ln -f "$snap" "$share/$name.snap" 2>/dev/null || cp "$snap" "$share/$name.snap"
    for c in $(lxc exec "$vm" -- snap components "$name" </dev/null \
        | awk 'NR > 1 && $2 == "installed" { sub(/^[^+]*\+/, "", $1); print $1 }'); do
        f=''
        for x in $comps; do
            # The name the file declares, whatever it is called.
            [ "$(unsquashfs -cat "$x" meta/component.yaml | sed -n 's/^component: *//p')" != "$name+$c" ] || f=$x
        done
        if [ -z "$f" ]; then
            echo "== $SUITE: no $name+$c component beside $snap, and a sideload drops the store's" >&2
            return 1
        fi
        ln -f "$f" "$share/$name+$c.comp" 2>/dev/null || cp "$f" "$share/$name+$c.comp"
        files+=("/mnt/sideload/$name+$c.comp")
    done
    echo "== $SUITE: $name from $snap ${files[*]}"
    if [ -n "$fresh" ]; then
        links=$(lxc exec "$vm" -- snap connections "$name" </dev/null \
            | awk -v n="$name:" '$2 != "-" && index($3, n) == 1 { print $2, $3 }')
        lxc exec "$vm" -- snap remove --purge "$name"
    fi
    lxc config device add "$vm" sideload disk source="$share" path=/mnt/sideload readonly=true
    lxc exec "$vm" -- snap install --dangerous "/mnt/sideload/$name.snap" "${files[@]}"
    lxc config device remove "$vm" sideload
    rm -r "${share:?}"
    lxc exec "$vm" -- snap connections "$name" </dev/null \
        | awk -v n="$name:" '$3 == "-" && index($2, n) == 1 { print $1, $2 }' \
        | while read -r iface plug; do
            [[ " $STORE_GRANTS " != *" $iface "* ]] || lxc exec "$vm" -- snap connect "$plug" </dev/null
        done
    # What the removal disconnected: the daemon's backend plug.
    while read -r plug iface; do
        [ -z "$plug" ] || lxc exec "$vm" -- snap connect "$plug" "$iface" </dev/null
    done <<< "$links"
}

# A copy's disk is cold: the first dictation reads the backends' snaps and
# models off it, and the guest sat at 100-250 ms/s of I/O pressure there while
# capture lost audio. Read them once the builds under test are in, before any
# step: a refresh or sideload replaces the files a read before it warmed.
preread() {
    local started=$EPOCHSECONDS
    lxc exec "$1" -- sh -c 'losetup -n -O BACK-FILE | grep "^/var/lib/snapd/snaps/myna" | xargs cat >/dev/null' </dev/null \
        || echo "== $SUITE: $1 pre-read failed, going on cold" >&2
    echo "== $SUITE: $1 backends read in $((EPOCHSECONDS - started))s"
}

# A copy is ready once its desktop answers (session_up) and the user manager
# has started the session's units, not a fixed 10 s after the first, which
# provisioning's wait_ready keeps (vm/lib.sh is in the image hash).
copy_ready() {
    local started=$EPOCHSECONDS state
    for _ in $(seq 225); do
        if on_vm "$1" "$(session_up)" >/dev/null 2>&1; then
            state=$(on_vm "$1" 'timeout 30 systemctl --user is-system-running --wait' 2>/dev/null) || true
            echo "== $SUITE: $1 ready in $((EPOCHSECONDS - started))s, user manager ${state:-still starting}"
            return 0
        fi
        sleep 2
    done
    echo "$1: session never settled" >&2
    return 1
}

# boot_copy SOURCE NAME: a fresh copy of SOURCE (a snapshot) booted to
# its desktop, with snapd quiet.
boot_copy() {
    lxc delete --force "$2" 2>/dev/null || true
    lxc copy "$1" "$2" -c limits.cpu="$E2E_VM_CPUS" -c limits.memory="$E2E_VM_MEMORY"
    lxc start "$2"
    copy_ready "$2"
    # The portal's Screenshot and GNOME's file chooser come from GNOME's
    # backend; a VM provisioned without it fails every suite that uses
    # them, so say that here instead.
    if [ "$E2E_DESKTOP" = gnome ] && ! lxc exec "$2" -- test -e /usr/share/xdg-desktop-portal/portals/gnome.portal; then
        echo "== $SUITE: $VM has no GNOME portal backend (xdg-desktop-portal-gnome): provision it again" >&2
        return 1
    fi
    # A copy boots into snapd's refresh window: a store refresh of myna in
    # flight refuses a sideload ("auto-refresh change in progress"), and one
    # after it would replace the snap under test.
    lxc exec "$2" -- snap refresh --hold >/dev/null
    wait_snapd_idle "$2"
}

# The builds under test put into VM $1, over its snapshot: the tree's myna,
# the run's backend channel, the sideloaded backends. $2 non-empty for a
# suite headed `# myna: store`, which keeps the store's myna and backends.
# $3 non-empty for a suite headed `# backends: store`, which keeps the
# backends the VM has (the store's) and sideloads none: snapd cannot fetch
# a component, gpu-nvidia, for a revision it does not know.
setup_copy() {
    local vm=$1 store=$2 bstore=${3:-} b snapvar compvar
    # Not over a machine without myna (`bare`): onboarding installs the store's.
    if [ -n "${E2E_MYNA_SNAP:-}" ] && [ -z "$store" ] \
        && lxc exec "$vm" -- snap list myna >/dev/null 2>&1; then
        install_myna_snap "$vm" "$E2E_MYNA_SNAP"
        # Tracking the channel this Settings installs from, as a person who
        # installed Myna through it does; else Diagnostics warns about myna.
        lxc exec "$vm" -- snap switch --channel="$MYNA_CHANNEL" myna
    fi
    if [ -n "${E2E_BACKEND_CHANNEL:-}" ] && [ -z "$store" ]; then
        refresh_backends "$vm" "$E2E_BACKEND_CHANNEL"
    fi
    for b in parakeet whisper funasr nemotron indicconformer; do
        snapvar=E2E_${b^^}_SNAP compvar=E2E_${b^^}_COMP
        [ -z "$bstore" ] || continue
        [ -z "${!snapvar:-}" ] || sideload_backend "$vm" "myna-$b" "${!snapvar}" "${!compvar:-}"
    done
}

# Set up once per snapshot, not once per suite: the setup above costs 1.5
# to 3 minutes a suite on a runner (the refresh alone 45 to 85 s), the same
# for every suite from one snapshot. When two or more suites of the run
# start from $SNAP, the first boots a copy of it, sets it up, and stops it
# as $VM-prep<suffix>-$SNAP/prepared; every suite from $SNAP then boots a
# copy of that, which is the snapshot's machine with the builds installed
# and logged in afresh. One such suite alone keeps the setup in its own
# copy, which saves the extra boot. Not `bare` (it has nothing to set up)
# nor a `# myna: store` suite.
declare -A PREPARED=() FROM=()
prepare() {
    local SUITE="prepare $SNAP" prep=$VM-prep$RUN_SUFFIX-$SNAP started=$EPOCHSECONDS
    echo "== $SUITE: from $VM/$SNAP, for ${FROM[$SNAP]} suites"
    PREPS+=("$prep")
    boot_copy "$VM/$SNAP" "$prep"
    setup_copy "$prep" ''
    # The suites' copies boot afresh: denials while setting up are here only.
    mkdir -p "$RUN_DIR/artifacts/$TAG-prepare-$SNAP"
    lxc exec "$prep" -- journalctl -b --no-pager -o short-precise > "$RUN_DIR/artifacts/$TAG-prepare-$SNAP/journal.log" || true
    if [ ! -s "$RUN_DIR/artifacts/$TAG-prepare-$SNAP/journal.log" ] \
        || ! python3 -I "$REPO/tests/lib/apparmor_denials.py" "$RUN_DIR/artifacts/$TAG-prepare-$SNAP/journal.log"; then
        echo "== $SUITE: AppArmor denials, or no journal; the run fails"
        summary "setting up \`$SNAP\` FAILED on AppArmor denials, or a journal it could not read"
        rc=1
    fi
    stop_vm "$prep"
    lxc snapshot "$prep" prepared
    PREPARED[$SNAP]=$prep/prepared
    "$REPO/dev/timed.sh" --record "e2e prepare $SNAP" "$((EPOCHSECONDS - started))" 0
    echo "== $SUITE: done in $((EPOCHSECONDS - started))s"
}

# One run of $SUITE from $SNAP into $ARTIFACTS; sets src and denied.
attempt() {
    local store='' bstore=''
    if grep -qx '# myna: store' "$FILE"; then store=1; fi
    if grep -qx '# backends: store' "$FILE"; then bstore=1; fi
    RUN=$VM-run$RUN_SUFFIX
    if [ -z "$store" ] && [ -z "$bstore" ] && [ -n "${PREPARED[$SNAP]:-}" ]; then
        echo "== $SUITE: from ${PREPARED[$SNAP]} ($SNAP, set up)"
        boot_copy "${PREPARED[$SNAP]}" "$RUN"
    else
        echo "== $SUITE: from $VM/$SNAP"
        boot_copy "$VM/$SNAP" "$RUN"
        [ "$SNAP" != bare ] || snapd_cache_seed "$RUN"
        setup_copy "$RUN" "$store" "$bstore"
    fi
    # A suite headed `# fresh-install: myna-NAME` has that backend installed
    # anew from the build under test, which runs its install hook.
    local fresh snapvar compvar
    fresh=$(sed -n 's/^# fresh-install: *//p' "$FILE")
    if [ -n "$fresh" ] && [ -z "$bstore" ]; then
        snapvar=E2E_${fresh#myna-}_SNAP compvar=E2E_${fresh#myna-}_COMP
        snapvar=${snapvar^^} compvar=${compvar^^}
        # No build of the backend means this change did not touch it, so its
        # install hook is the channel's, which an earlier build proved.
        if [ -n "${!snapvar:-}" ]; then
            sideload_backend "$RUN" "$fresh" "${!snapvar}" "${!compvar:-}" fresh
        else
            echo "== $SUITE: no ${snapvar} built, keeping the channel's $fresh"
        fi
    fi
    preread "$RUN"
    note_backends "$RUN"

    if [ -z "${E2E_DIARIZATION_SNAP:-}" ] && [ -n "${E2E_DIARIZATION_CHANNEL:-}" ] && grep -qx '# diarization: sideload' "$FILE"; then
        lxc exec "$RUN" -- sh -c "snap install myna-diarization --channel=$E2E_DIARIZATION_CHANNEL && snap install myna-diarization+model-nemotron-3-diarization-int8 --channel=$E2E_DIARIZATION_CHANNEL"
    elif [ -n "${E2E_DIARIZATION_SNAP:-}" ] && grep -qx '# diarization: sideload' "$FILE"; then
        lxc file push "$E2E_DIARIZATION_SNAP" "$RUN/root/myna-diarization.snap"
        comp=''
        if [ -n "${E2E_DIARIZATION_COMP:-}" ]; then
            lxc file push "$E2E_DIARIZATION_COMP" "$RUN/root/myna-diarization+model-nemotron-3-diarization-int8.comp"
            comp=/root/myna-diarization+model-nemotron-3-diarization-int8.comp
        fi
        lxc exec "$RUN" -- snap install --dangerous /root/myna-diarization.snap $comp
    fi

    on_vm "$RUN" 'mkdir -p myna-shot/schemas'
    HUD_HOST=$(dirname "$BINARY")/myna-hud-host
    [ -e "$HUD_HOST" ] || HUD_HOST=''
    # Files only: the tools' own tests leave a __pycache__ there.
    local tool tools=()
    for tool in "$HERE"/tools/*; do [ ! -f "$tool" ] || tools+=("$tool"); done
    lxc file push --uid 1000 --gid 1000 --mode 0755 "$BINARY" ${HUD_HOST:+"$HUD_HOST"} "${tools[@]}" "$RUN/home/ubuntu/myna-shot/"
    lxc file push --uid 1000 --gid 1000 "$REPO"/client/data/glib-2.0/schemas/*.gschema.xml "$RUN/home/ubuntu/myna-shot/schemas/"

    # A Shell crash leaves a symbolised core in the artifacts (tools/cores.sh).
    [ "$E2E_DESKTOP" != gnome ] || lxc exec "$RUN" -- /home/ubuntu/myna-shot/cores.sh arm || true

    # The guest's CPU time against the host's, to lay lost capture against.
    on_vm "$RUN" 'mkdir -p myna-shot/out'
    lxc exec "$RUN" -- setsid -f /home/ubuntu/myna-shot/cpu-sample.sh /home/ubuntu/myna-shot/out/cpu-guest.log
    lxc exec "$RUN" -- sh -c 'setsid -f /home/ubuntu/myna-shot/stall-probe.py /home/ubuntu/myna-shot/out/stall-guest.log >/dev/null 2>&1 </dev/null'
    "$HERE"/tools/cpu-sample.sh "$ARTIFACTS/cpu-host.log" $$ & sampler=$!

    src=0
    # A hung step fails its suite, not the whole job at its timeout.
    VM=$RUN REL=$REL DESKTOP=$E2E_DESKTOP timeout -k 30 "$E2E_SUITE_TIMEOUT" bash "$FILE" 2>&1 \
        | stamp_lines "$ARTIFACTS/suite.log" || src=$?
    if [ "$src" = 124 ] || [ "$src" = 137 ]; then
        echo "FAIL: $SUITE still ran after ${E2E_SUITE_TIMEOUT}s and was stopped" | stamp_lines "$ARTIFACTS/suite.log"
    fi
    echo "== $SUITE rc=$src"
    kill "$sampler"; sampler=''

    [ "$E2E_DESKTOP" != gnome ] \
        || lxc exec "$RUN" -- /home/ubuntu/myna-shot/cores.sh harvest /home/ubuntu/myna-shot/out/cores \
        | stamp_lines "$ARTIFACTS/suite.log" || true
    if [ -n "${E2E_COVERAGE:-}" ]; then
        # The snap's processes write under their snap's common dir, which the
        # guest user reads: next to the apps' own profiles.
        lxc exec "$RUN" -- su - ubuntu -c 'mkdir -p myna-shot/out/prof; ls -la snap/myna/common/prof 2>&1 | tail -n +2; cp -n snap/myna/common/prof/*.profraw myna-shot/out/prof/' 2>&1 \
            | sed 's/^/cov: /' | stamp_lines "$ARTIFACTS/suite.log" || true
    fi
    lxc file pull -r "$RUN/home/ubuntu/myna-shot/out" "$ARTIFACTS/" || true
    # A prebuilt binary's shard has no workshop to export in: the suite's
    # profiles become one profdata here and the raw dumps go.
    if [ -n "${E2E_COVERAGE:-}" ] && [ -f "$(dirname "$BINARY")/llvm/bin/llvm-profdata" ] && compgen -G "$ARTIFACTS/out/prof/*.profraw" >/dev/null; then
        chmod +x "$(dirname "$BINARY")/llvm/bin/llvm-profdata" # an artifact keeps no modes
        "$(dirname "$BINARY")/llvm/bin/llvm-profdata" merge -sparse -o "$ARTIFACTS/out/prof/suite.profdata" "$ARTIFACTS"/out/prof/*.profraw \
            && rm -f "$ARTIFACTS"/out/prof/*.profraw
    fi
    # A press the suite had to repeat is no pass to hide: it stays in the log.
    if [ -s "$ARTIFACTS/out/press-retries.log" ]; then
        while IFS= read -r line; do
            echo "note: $SUITE: press retried: $line" | stamp_lines "$ARTIFACTS/suite.log"
        done < "$ARTIFACTS/out/press-retries.log"
    fi
    if [ -d "$ARTIFACTS/out/shots/$SUITE" ]; then
        { mkdir -p "$SHOTS_DIR" && mv "$ARTIFACTS/out/shots/$SUITE" "$SHOTS_DIR/$SUITE"; } \
            || echo "note: $SUITE: screenshots not collected in $SHOTS_DIR" | stamp_lines "$ARTIFACTS/suite.log"
    fi
    lxc exec "$RUN" -- journalctl -b --no-pager -o short-precise > "$ARTIFACTS/journal.log" || true
    lxc delete --force "$RUN"
    # The copy booted for this suite, so its whole boot is the suite's window.
    # A journal that could not be read proves no absence of denials.
    if [ ! -s "$ARTIFACTS/journal.log" ]; then
        echo "== $SUITE: no journal, so no AppArmor verdict"
        denied=1
    elif ! python3 -I "$REPO/tests/lib/apparmor_denials.py" "$ARTIFACTS/journal.log"; then
        echo "== $SUITE: AppArmor denials"
        denied=1
    fi
}

summary() { [ -z "${GITHUB_STEP_SUMMARY:-}" ] || echo "- $TAG: $1" >> "$GITHUB_STEP_SUMMARY"; }

E2E_SUITE_TIMEOUT=${E2E_SUITE_TIMEOUT:-2400}
rc=0 ran=0

# Whether suite file $1 runs here: on this desktop, with what it requires.
# Whether a `# requires:` word is met: one of its `|` alternatives is set.
required_met() {
    local alt
    for alt in ${1//|/ }; do
        [ -z "${!alt:-}" ] || return 0
        # What the late inputs may still set counts as met until they are in.
        if [ -n "$late_pending" ]; then
            case $alt in E2E_MYNA_SNAP | E2E_PARAKEET_* | E2E_WHISPER_* | E2E_FUNASR_* | E2E_NEMOTRON_* | E2E_INDICCONFORMER_*) return 0 ;; esac
        fi
    done
    return 1
}
late_pending=${E2E_LATE_INPUTS:+1}
late_inputs() {
    local out k v
    [ -n "$late_pending" ] || return 0
    late_pending=''
    out=$("$E2E_LATE_INPUTS") || { echo "== the late inputs did not arrive; the run fails" >&2; exit 1; }
    while IFS='=' read -r k v; do
        [ -z "$k" ] || export "$k=$v"
    done <<< "$out"
    cov_myna_snap
}
# A backend the branch did not build (its inputs are main's) has no late
# input; a suite that sideloads one takes main's build from the channel.
store_inputs() {
    local need name var v out
    [ -n "${E2E_BACKEND_CHANNEL:-}" ] || return 0
    for need in "$@"; do
        case $need in E2E_*_SNAP) ;; *) continue ;; esac
        name=${need#E2E_} name=${name%_SNAP}
        case $name in PARAKEET | WHISPER | FUNASR | NEMOTRON | INDICCONFORMER) ;; *) continue ;; esac
        [ -z "${!need:-}" ] || continue
        out=$("$HERE/store-input.sh" "${name,,}" "$E2E_BACKEND_CHANNEL" "$RUN_DIR/store-inputs") \
            || { echo "== no store build of $name; the run fails" >&2; return 0; }
        while IFS='=' read -r var v; do
            [ -z "$var" ] || export "$var=$v"
        done <<< "$out"
    done
}
runs_here() {
    local need desktops required
    read -ra desktops <<< "$(sed -n 's/^# desktops: //p' "$1")"
    [ ${#desktops[@]} = 0 ] || [[ " ${desktops[*]} " == *" $E2E_DESKTOP "* ]] || return 1
    read -ra required <<< "$(sed -n 's/^# requires: //p' "$1")"
    for need in "${required[@]}"; do required_met "$need" || return 1; done
}
# Late inputs: the suites that take nothing from them first.
if [ -n "$late_pending" ]; then
    first=() rest=()
    for SUITE in "${SUITES[@]}"; do
        FILE=$HERE/suites/$SUITE.sh
        if [ "$(sed -n 's/^# snapshot: //p' "$FILE")" = bare ] || grep -qx '# myna: store' "$FILE"; then
            first+=("$SUITE")
        else
            rest+=("$SUITE")
        fi
    done
    SUITES=("${first[@]}" "${rest[@]}")
fi
# How many suites start from each snapshot with the builds set up.
if [ -n "${E2E_MYNA_SNAP:-}${E2E_BACKEND_CHANNEL:-}${E2E_PARAKEET_SNAP:-}${E2E_WHISPER_SNAP:-}${E2E_FUNASR_SNAP:-}${E2E_NEMOTRON_SNAP:-}${E2E_INDICCONFORMER_SNAP:-}" ]; then
    for SUITE in "${SUITES[@]}"; do
        FILE=$HERE/suites/$SUITE.sh
        SNAP=$(sed -n 's/^# snapshot: //p' "$FILE")
        if [ "$SNAP" = bare ] || grep -qx '# myna: store' "$FILE" || grep -qx '# backends: store' "$FILE" || ! runs_here "$FILE"; then continue; fi
        FROM[$SNAP]=$((${FROM[$SNAP]:-0} + 1))
    done
fi

for SUITE in "${SUITES[@]}"; do
    FILE=$HERE/suites/$SUITE.sh
    SNAP=$(sed -n 's/^# snapshot: //p' "$FILE")
    read -ra desktops <<< "$(sed -n 's/^# desktops: //p' "$FILE")"
    if [ ${#desktops[@]} != 0 ] && [[ " ${desktops[*]} " != *" $E2E_DESKTOP "* ]]; then
        echo "== $SUITE: not run, ${desktops[*]} only"
        summary "suite \`$SUITE\` not run, ${desktops[*]} only"
        continue
    fi
    # The first suite with myna installed has the late inputs it needs.
    # A suite that keeps the store's myna but sideloads the tree's over it
    # (`# requires: E2E_MYNA_SNAP`, upgrade-state) needs them too.
    if [ -n "$late_pending" ] && [ "$SNAP" != bare ] \
        && { ! grep -qx '# myna: store' "$FILE" || grep -qE '^# requires: .*E2E_MYNA_SNAP' "$FILE"; }; then
        late_inputs
    fi
    # Every variable a suite requires must be set.
    NEEDS=''
    read -ra required <<< "$(sed -n 's/^# requires: //p' "$FILE")"
    store_inputs "${required[@]}"
    for need in "${required[@]}"; do
        required_met "$need" || NEEDS="$NEEDS${NEEDS:+ }$need"
    done
    if [ -n "$NEEDS" ]; then
        if [ -z "$NAMED" ] && grep -qx '# opt-in' "$FILE"; then
            echo "== $SUITE: not run, opt-in ($NEEDS)"
            summary "suite \`$SUITE\` not run, opt-in ($NEEDS)"
            continue
        fi
        echo "== $SUITE: SKIPPED, $NEEDS is not set; the run fails"
        summary "suite \`$SUITE\` SKIPPED, $NEEDS is not set"
        [ -z "${GITHUB_ACTIONS:-}" ] || echo "::error title=e2e $TAG $SUITE skipped::$NEEDS is not set"
        rc=1
        continue
    fi
    ran=$((ran + 1))
    # The dictation stage holds the tree's fake backend, so the published
    # image lacks it and CI (E2E_PROVISION=0) leaves it to the first suite
    # that starts from it: a shard with none never pays its 50 s.
    if [ "$SNAP" = dictation ] && ! snapshots "$VM" | grep -qx dictation; then
        "$REPO/dev/timed.sh" "$HERE/vm/provision.sh" --release "$REL" --desktop "$E2E_DESKTOP"
    fi
    snapshots "$VM" | grep -qx "$SNAP" \
        || { echo "$VM lacks snapshot $SNAP; run vm/provision.sh --release $REL --desktop $E2E_DESKTOP" >&2; exit 1; }
    ARTIFACTS=$RUN_DIR/artifacts/$TAG-$SUITE
    rm -rf "$ARTIFACTS" "${SHOTS_DIR:?}/$SUITE"; mkdir -p "$ARTIFACTS"

    if [ "${FROM[$SNAP]:-0}" -ge 2 ] && [ -z "${PREPARED[$SNAP]:-}" ] && ! grep -qx '# myna: store' "$FILE" && ! grep -qx '# backends: store' "$FILE"; then
        prepare
    fi
    started=$EPOCHSECONDS denied=0
    attempt
    # A virtual runner's host stops the vCPUs for tens of milliseconds now
    # and then, longer than a graph cycle, and capture loses audio and ends
    # the dictation. That says nothing about the suite, so a failed suite
    # whose daemon lost audio runs once more. No loss is lab hardware's to
    # test (Testflinger), not a VM's.
    if [ "$src" != 0 ] && grep -q '\] ctrl: capture lost' "$ARTIFACTS/journal.log"; then
        echo "== $SUITE: capture lost audio, inconclusive; once more"
        rm -rf "$ARTIFACTS-lost-audio" "${SHOTS_DIR:?}/$SUITE"
        mv "$ARTIFACTS" "$ARTIFACTS-lost-audio"; mkdir -p "$ARTIFACTS"
        attempt
    fi
    # Whatever still fails is the code's, unless it failed where the daemon
    # lost audio while the runner's host stopped the guest (inconclusive.py):
    # then the suite is neither passed nor failed, and says so.
    verdict=$src
    if [ "$src" != 0 ]; then
        if python3 -I "$HERE/tools/inconclusive.py" classify --suite "$SUITE" --tag "$TAG" --json "$ARTIFACTS/classified.json" \
            --suite-log "$ARTIFACTS/suite.log" --journal "$ARTIFACTS/journal.log" \
            --cpu "$ARTIFACTS/out/cpu-guest.log" --stalls "$ARTIFACTS/out/stall-guest.log" | tee "$ARTIFACTS/classified.txt"; then
            src=0 verdict=inconclusive
            mkdir -p "$RUN_DIR/inconclusive"; cp "$ARTIFACTS/classified.json" "$RUN_DIR/inconclusive/$TAG-$SUITE.json"
            echo "::warning title=INCONCLUSIVE e2e $TAG $SUITE::lost audio while the host stopped the guest; not passed, not failed (see the job summary)"
            [ -z "${GITHUB_STEP_SUMMARY:-}" ] || echo "- $TAG: suite \`$SUITE\` INCONCLUSIVE, neither passed nor failed: $(head -1 "$ARTIFACTS/classified.txt")" >> "$GITHUB_STEP_SUMMARY"
        fi
    fi
    if [ "$src" != 0 ]; then
        echo "== $SUITE: the snaps it tested"
        cat "$ARTIFACTS/snaps.txt"
    fi
    # Denials fail the suite, whatever it asserted.
    if [ "$denied" != 0 ]; then
        src=1 verdict=1
        summary "suite \`$SUITE\` FAILED on AppArmor denials, or a journal it could not read"
    fi
    "$REPO/dev/timed.sh" --record "e2e suite $SUITE" "$((EPOCHSECONDS - started))" "$verdict"
    echo "== $SUITE: done rc=$src ($verdict) in $((EPOCHSECONDS - started))s"
    [ "$src" = 0 ] || rc=1
done
if [ "$ran" = 0 ] && [ -n "$SHARD" ]; then
    # Every suite in this shard is for other desktops: the shard check
    # (--list, test_shards.py) already proves each suite runs in some job.
    echo "== shard $SHARD has no suite for $TAG"
    summary "shard $SHARD has no suite for $TAG"
elif [ "$ran" = 0 ]; then
    echo "== no suite ran on $TAG"
    summary "NO SUITE RAN"
    rc=1
fi
# This run's suites only: artifacts/ keeps earlier runs' too, from other
# builds. A lost-audio first attempt ran the same build and counts.
if [ -n "${E2E_COVERAGE:-}" ] && [ -z "$PREBUILT" ]; then
    PROF=$REPO/client/target/e2e-prof-$TAG
    rm -rf "$PROF"; mkdir -p "$PROF" "$REPO/client/target/coverage"
    for SUITE in "${SUITES[@]}"; do
        for d in "$RUN_DIR/artifacts/$TAG-$SUITE" "$RUN_DIR/artifacts/$TAG-$SUITE-lost-audio"; do
            if [ -d "$d/out/prof" ]; then cp "$d"/out/prof/*.profraw "$PROF/"; fi
        done
    done
    (cd "$REPO" && workshop exec myna-noble -- /project/e2e-tests/coverage-export.sh \
        "/project/client/target/e2e-prof-$TAG" "/project/client/target/coverage/e2e-$TAG.cobertura.xml" "$(git -C "$REPO" rev-parse HEAD:client)" \
        /home/workshop/target-cov/release/myna-config /home/workshop/target-cov/release/myna-hud-host) || rc=1
fi
echo "== artifacts in $RUN_DIR/artifacts"
exit $rc
