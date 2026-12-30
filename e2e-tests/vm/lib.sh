# shellcheck shell=bash
# Shared helpers for the e2e scripts. Source, do not execute.

# lxc reads stdin even when it has nothing to send; under ssh (Testflinger)
# that hangs the caller.
[ -t 0 ] || exec </dev/null

E2E_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export RUN_DIR=$E2E_ROOT/.run
RELEASES="noble resolute stonking"
DESKTOPS="gnome xubuntu kde"
# The guest's RAM. CI's runners take the 6GiB the desktops were sized for; a
# laptop that is also somebody's desktop sets E2E_VM_MEMORY=4GiB (it applies
# to every copy a suite runs in, whatever the VM was provisioned with).
export E2E_VM_MEMORY=${E2E_VM_MEMORY:-6GiB}
# The guest's vCPUs: one fewer than CI's 4-core runner, which needs a core of
# its own for QEMU, LXD and the suite's lxc exec polling. With all four the
# runner took the vCPUs from the guest mid-dictation, and capture lost audio
# (out/cpu-guest.log: steal and CPU pressure at the loss). Every copy too.
export E2E_VM_CPUS=${E2E_VM_CPUS:-3}
# Which desktop the VM runs; scripts take --desktop to override.
export E2E_DESKTOP=${E2E_DESKTOP:-gnome}
# The pool new VMs go in. Every per-suite copy lives in the pool of its
# source, and on `dir` each is a full copy of the disk, so prefer a
# copy-on-write pool when the machine has one: `vms` (chug's dedicated
# disk), then `e2e` (CI's btrfs pool). E2E_POOL='' forces the default pool.
if [ -z "${E2E_POOL+x}" ]; then
    E2E_POOL=''
    for _pool in vms e2e; do
        if lxc storage show "$_pool" >/dev/null 2>&1; then E2E_POOL=$_pool; break; fi
    done
fi
export E2E_POOL

# Every Myna VM is myna-<role>-<desktop>-<release>[-<suffix>]: role e2e
# for the provisioned VMs, try and blank for try-desktop.sh's, lab for
# dev/lab's copies. A run's copies add -run-<id> or -prep-<id>-<snapshot>,
# and E2E_VM_SUFFIX names a VM rebuilt beside the live one (refresh.sh).
vm_name() {
    echo "myna-e2e-$E2E_DESKTOP-$1${E2E_VM_SUFFIX:-}"
}

check_desktop() {
    case " $DESKTOPS " in *" $E2E_DESKTOP "*) ;; *) echo "--desktop one of: $DESKTOPS" >&2; exit 2 ;; esac
}

# The cloud-init user-data for the desktop: the shared part merged with the
# desktop's, as a MIME multipart whose parts append their lists.
user_data() {
    local b=e2e-boundary f
    printf 'Content-Type: multipart/mixed; boundary="%s"\nMIME-Version: 1.0\n\n' "$b"
    for f in common "$E2E_DESKTOP"; do
        printf -- '--%s\nContent-Type: text/cloud-config\nX-Merge-Type: list(append)+dict(recurse_array)+str()\n\n' "$b"
        cat "$E2E_ROOT/vm/user-data.$f"
        printf '\n'
    done
    printf -- '--%s--\n' "$b"
}

check_release() {
    case " $RELEASES " in *" $1 "*) ;; *) echo "--release one of: $RELEASES" >&2; exit 2 ;; esac
}

# The released series boot from cloud-images' releases stream, the devel
# series from the daily one.
image() {
    case $1 in stonking) echo "ubuntu-daily:$1" ;; *) echo "ubuntu:$1" ;; esac
}

# Run a command as the autologin user, inside its graphical session's
# environment. An X11 desktop's display server is reachable with DISPLAY and
# the session's cookie; KWin's Wayland socket is wayland-0 in the runtime dir.
# GNOME's suites draw on their own Xvfb, so they need neither.
on_vm() {
    local vm=$1; shift
    local display=()
    case $E2E_DESKTOP in
        xubuntu) display=(--env DISPLAY=:0 --env XAUTHORITY=/home/ubuntu/.Xauthority) ;;
        kde) display=(--env WAYLAND_DISPLAY=wayland-0 --env XDG_SESSION_TYPE=wayland --env XDG_CURRENT_DESKTOP=KDE) ;;
    esac
    # An instrumented build (run-suite.sh, E2E_COVERAGE) writes its profiles
    # into out/, which run-suite.sh pulls; %c writes them as the app runs.
    local cov=()
    [ -z "${E2E_COVERAGE:-}" ] || cov=(--env "LLVM_PROFILE_FILE=/home/ubuntu/myna-shot/out/prof/%c%p-%m.profraw")
    lxc exec "$vm" --user 1000 --group 1000 --cwd /home/ubuntu \
        --env HOME=/home/ubuntu --env USER=ubuntu "${cov[@]}" \
        --env XDG_RUNTIME_DIR=/run/user/1000 \
        --env DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus \
        "${display[@]}" -- bash -c "$*"
}

# Wait for cloud-init to finish. Short polls, not one `status --wait`: the
# agent restarts while cloud-init upgrades packages and takes a long exec
# down with it. A copy has cloud-init disabled.
wait_booted() {
    local status
    for _ in $(seq 600); do
        # Exit 2 is "done" with recoverable errors: keep the output.
        status=$(lxc exec "$1" -- cloud-init status 2>/dev/null || true)
        case $status in
            *done*|*disabled*) return 0 ;;
            *error*) lxc exec "$1" -- cloud-init status --long >&2; return 1 ;;
        esac
        sleep 2
    done
    echo "$1: cloud-init not done after 20 min" >&2
    return 1
}

# Probe run in the VM as the user: succeeds once the desktop's session is
# settled. The bus socket existing is not the session being settled: an app
# launched before the shell owns its name can exit early.
session_up() {
    case $E2E_DESKTOP in
        gnome) echo 'gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.freedesktop.DBus.Peer.Ping' ;;
        # The session manager, the settings daemon (live keyboard shortcuts
        # need it) and a usable X display.
        xubuntu) echo 'pgrep -u 1000 -x xfce4-session && pgrep -u 1000 -x xfsettingsd && xdpyinfo' ;;
        # The compositor's socket and the shell answering on the bus.
        kde) echo 'pgrep -u 1000 -x kwin_wayland && test -S /run/user/1000/wayland-0 && gdbus call --session -d org.kde.plasmashell -o / -m org.freedesktop.DBus.Peer.Ping' ;;
    esac
}

# Boot, then wait for the desktop's session.
wait_ready() {
    local vm=$1
    wait_booted "$vm"
    for _ in $(seq 90); do
        on_vm "$vm" "$(session_up)" >/dev/null 2>&1 && { sleep 10; return 0; }
        sleep 5
    done
    echo "$vm: session never settled" >&2
    return 1
}

# Wait until snapd has seeded and has no change in flight (a failed change
# is over, and stays in the list: a retry after a download error must pass).
wait_snapd_idle() {
    # shellcheck disable=SC2016 # expands in the VM
    # A test VM never auto-refreshes: an edge publish mid-run otherwise
    # starts an auto-refresh that refuses the next install ("has
    # auto-refresh change in progress"). Explicit refreshes still run.
    lxc exec "$1" -- bash -c 'snap wait system seed.loaded
snap refresh --hold >/dev/null
for _ in $(seq 300); do
    [ -z "$(snap changes | awk "NR>1 && \$2 != \"Done\" && \$2 != \"Hold\" && \$2 != \"Error\" && \$2 != \"Undone\"")" ] && exit 0
    sleep 5
done
echo "snapd still busy" >&2; exit 1'
}

# The snaps a provisioning stage downloaded, kept on the host by sha3-384
# (snapd's own cache key), so a suite from `bare` installs them without
# fetching them again: onboarding-full otherwise re-downloads ~800 MB the
# same job already fetched, and a slow store runs out its time.
# E2E_SNAPD_CACHE: one cache for every checkout on a machine (dev/lab).
SNAPD_CACHE=${E2E_SNAPD_CACHE:-$RUN_DIR/snapd-cache}
snapd_cache_save() {
    local tmp f
    mkdir -p "$SNAPD_CACHE"
    tmp=$(mktemp -d "$RUN_DIR/snapd-cache-pull.XXXXXX")
    if lxc file pull -r "$1/var/lib/snapd/cache" "$tmp/" 2>/dev/null; then
        for f in "$tmp"/cache/*; do
            [ ! -f "$f" ] || [ -e "$SNAPD_CACHE/${f##*/}" ] || mv "$f" "$SNAPD_CACHE/"
        done
    fi
    rm -rf "$tmp"
    echo "== snapd cache: $(find "$SNAPD_CACHE" -type f | wc -l) blobs, $(du -sh "$SNAPD_CACHE" | cut -f1)"
}

# Put the saved blobs in VM $1's snapd cache. snapd prunes unreferenced
# entries, and its periodic cleanup drops even linked ones, so each blob is
# also kept under /var/cache/e2e-blobs and relinked whenever it goes.
snapd_cache_seed() {
    [ -n "$(find "$SNAPD_CACHE" -type f 2>/dev/null | head -1)" ] || return 0
    lxc exec "$1" -- mkdir -p /var/lib/snapd/cache /var/cache/e2e-blobs
    lxc file push "$SNAPD_CACHE"/* "$1/var/cache/e2e-blobs/"
    # shellcheck disable=SC2016 # expands in the VM
    lxc exec "$1" -- sh -c 'setsid -f sh -c '\''while :; do
    for f in /var/cache/e2e-blobs/*; do
        [ -e "/var/lib/snapd/cache/${f##*/}" ] || ln "$f" /var/lib/snapd/cache/
    done
    sleep 1
done'\'' </dev/null >/dev/null 2>&1'
}

# install_myna_snap VM PATH: the myna snap at PATH over VM's, keeping its
# connections. A running HUD blocks the install (issue #38): stop the daemon,
# whose bus name keeps the shell extension or the Xfce host respawning it,
# and wait for the HUD to go. The service comes back after.
install_myna_snap() {
    lxc file push "$2" "$1/root/myna.snap"
    # shellcheck disable=SC2016 # expands in the VM
    on_vm "$1" 'systemctl --user stop snap.myna.myna.service
    pkill -x myna-hud-host || true
    # One still starting is not called myna-hud yet, but snapd already counts
    # its scope: gone means no launch, no scope and no process, twice running.
    # A scope that failed holds no process, but stays listed until it is reset.
    scopes() { systemctl --user list-units --no-legend --state=active,activating,deactivating "snap.myna.hud*.scope"; }
    gone=0
    for _ in $(seq 40); do
        if pgrep -x myna-hud >/dev/null || pgrep -f "[s]nap run myna\.hud" >/dev/null \
            || scopes | grep . >/dev/null; then
            gone=0
            systemctl --user stop "snap.myna.hud*.scope" || true
            pkill -x myna-hud || true
        else
            gone=$((gone + 1))
            [ "$gone" -lt 2 ] || exit 0
        fi
        sleep 0.5
    done
    { echo "the HUD did not stop"; scopes; pgrep -af "myna[-.]hud"; } >&2; exit 1'
    lxc exec "$1" -- snap install --dangerous /root/myna.snap
    on_vm "$1" 'systemctl --user start snap.myna.myna.service'
}

# Shut down cleanly before a snapshot; a devel-series guest can outlast
# LXD's default timeout, and then power-off is the lesser harm.
stop_vm() { lxc stop --timeout 180 "$1" || lxc stop --force "$1"; }

snapshots() { lxc query "/1.0/instances/$1/snapshots?recursion=1" | jq -r '.[].name'; }

# A caching apt proxy reachable from the guests, so a refresh of nine VMs
# fetches each package once over a slow link. E2E_APT_PROXY=URL names one,
# E2E_APT_PROXY= none; unset, an apt-cacher-ng on the LXD bridge's :3142 is
# used when there is one (chug has it). Prints nothing without a proxy.
apt_proxy() {
    local ip
    [ -z "${E2E_APT_PROXY+x}" ] || { echo "$E2E_APT_PROXY"; return 0; }
    ip=$(lxc network get lxdbr0 ipv4.address 2>/dev/null | cut -d/ -f1) || return 0
    if [ -n "$ip" ] && (exec 3<>"/dev/tcp/$ip/3142") 2>/dev/null; then echo "http://$ip:3142"; fi
}

# The VMs that exist: "desktop:release" for each the matrix could hold.
existing_targets() {
    local d r
    for d in $DESKTOPS; do
        for r in $RELEASES; do
            if lxc info "$(E2E_DESKTOP=$d vm_name "$r")" >/dev/null 2>&1; then echo "$d:$r"; fi
        done
    done
}

# parallel_jobs CAP FUNCTION TARGET...: run FUNCTION TARGET for each target,
# at most CAP at a time, logging to $JOBS_DIR/<desktop>-<release>.log and
# leaving .rc and .sec beside it. Returns 1 when any failed. Callers install
# their own cleanup trap; children are signalled by `kill_jobs`.
JOB_PIDS=()
parallel_jobs() {
    local cap=$1 fn=$2 t tag; shift 2
    mkdir -p "$JOBS_DIR"
    for t in "$@"; do
        while [ "$(jobs -rp | wc -l)" -ge "$cap" ]; do wait -n || true; done
        tag=${t//:/-}
        rm -f "$JOBS_DIR/$tag".{rc,sec}
        (
            started=$EPOCHSECONDS
            rc=0
            "$fn" "$t" >"$JOBS_DIR/$tag.log" 2>&1 || rc=$?
            echo "$((EPOCHSECONDS - started))" >"$JOBS_DIR/$tag.sec"
            echo "$rc" >"$JOBS_DIR/$tag.rc"
        ) &
        JOB_PIDS+=($!)
    done
    wait || true
    for t in "$@"; do [ "$(cat "$JOBS_DIR/${t//:/-}.rc" 2>/dev/null)" = 0 ] || return 1; done
}

kill_jobs() {
    local p
    for p in "${JOB_PIDS[@]}"; do
        pkill -TERM -P "$p" 2>/dev/null || true
        kill "$p" 2>/dev/null || true
    done
}

# Stop the target's VM and any suite copy of it a killed run left running.
stop_target() {
    local d=${1%%:*} r=${1##*:} vm
    vm=$(E2E_DESKTOP=$d vm_name "$r")
    lxc delete --force "$vm-run" 2>/dev/null || true
    lxc stop --force "$vm" 2>/dev/null || true
}

# Run "$@" under the shared perf-gate lock, after any waiting exclusive
# measurement (its want-x file) has gone. Without E2E_PERF_LOCK, just run it.
under_perf_lock() {
    [ -n "${E2E_PERF_LOCK:-}" ] || { "$@"; return; }
    local want="${E2E_PERF_LOCK%.lock}.want-x"
    while [ -e "$want" ]; do sleep "${E2E_PERF_WANT_POLL:-30}"; done
    (
        flock -s 9 || exit 1
        "$@"
    ) 9>>"$E2E_PERF_LOCK"
}
