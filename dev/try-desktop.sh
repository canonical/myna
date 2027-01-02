#!/usr/bin/env bash
# A desktop VM running THIS tree's Myna, to try by hand (not a test).
#
# Usage: dev/try-desktop.sh --desktop xubuntu|gnome|kde --release noble|resolute|stonking ACTION
#          [--onboard|--blank] [--host HOST|local] [--head] [--snap head|FILE]...
#   (or: make try-desktop DESKTOP=xubuntu RELEASE=noble ACTION=up)
#
#   up       create myna-try-<desktop>-<release> from the e2e VM's `installed`
#            snapshot (provisioned first when missing), install the myna snap
#            and the myna-config deb built from HEAD, snapshot `fresh`, start
#   update   rebuild what HEAD changed, install it over the running VM, restart
#            the daemon and HUD host; settings and files are kept
#   console  start the VM if needed and open its desktop (SPICE, remote-viewer)
#   audio    point the VM at the host's audio again (after the host's
#            pipewire-pulse restarted), or at other devices: TRY_HOST_SOURCE
#            and TRY_HOST_SINK name host pulse devices (default: the host's)
#   reset    restore `fresh` (the artifacts of the last `up`) and start
#   down     stop the VM (it is kept) and stop sharing the host's audio
#   delete   remove the VM, keeping the e2e VMs and the build caches
#   status   state, installed versions
#   onboard  a desktop with ONLY the myna-config deb, to go through Settings'
#            onboarding by hand from scratch, with the desktop's editor to
#            dictate into and the login ubuntu/ubuntu: see below
#   blank    a desktop with NO Myna at all, to install it by hand: see below
#   keep NAME, reset [NAME], list   the saved states of a blank VM (--blank)
#
# Blank slate: `blank` creates myna-blank-<desktop>-<release> on chug from the
# e2e VM's `bare` snapshot (no myna deb, no snaps) with the host's audio
# tunnelled, seeds the snapd cache with what Myna's install downloads (so
# `snap install` is fast but is still the store's path), and snapshots `blank`.
# Install Myna in it the way a user would (add-apt-repository
# ppa:charles05/myna-edge, apt install myna-config; or snap install myna).
# Then either
#   reset         back to blank (seconds; the VM's disk is restored)
#   keep NAME     save the current state as NAME and carry on in this VM
#   reset NAME    return to the state saved as NAME
#   list          the saved states
#   delete        remove the VM (kept states stay; `delete NAME` removes one)
# Run again, `blank` on an existing VM only starts it as it is. A kept state is a stopped
# copy of the VM, myna-blank-<desktop>-<release>--NAME (a zfs clone, cheap):
# LXD cannot restore a snapshot that has later snapshots without destroying them.
#
# Onboarding from scratch: `onboard` creates myna-onboard-<desktop>-<release>
# from the e2e VM's `bare` snapshot (no myna snaps, no user-daemons flag),
# installs the myna-config deb of the edge PPA (ppa:charles05/myna-edge, the
# state Charles runs; ready in seconds) or, with --head, one built from HEAD
# with PPA_TAG=edge, and snapshots `onboard`; Settings' onboarding then
# installs the snaps itself, from the channel the deb names: both debs are the
# edge flavour, so latest/edge/main. What it will download (myna, myna-parakeet,
# its int8 model and the runtime snaps they pull in: dev/prime-snap-cache.py asks the store for the
# current revisions) is put in the VM's snapd cache first, from the host's
# shared cache, which fetches a blob only when its revision moved. Run it
# again to throw away what the last session did: the `onboard` snapshot is restored (seconds on zfs, never a reprovision) and
# the desktop is up again. It rebuilds the VM instead when the request differs
# from the snapshot (another HEAD, --head, other --snap). --snap FILE sideloads a
# snap built from the tree (repeatable; `head` builds the myna snap from HEAD)
# for unpublished work; its .comp files are installed with it when they sit
# beside it. console, audio, down, delete and status take --onboard to act on
# this VM rather than the `up` one.
#
# Where: onboarding VMs live on chug (--host, default 192.168.1.101, TRY_HOST;
# `local` for this machine), whose zfs pool `vms` and `bare` snapshots exist
# and where VMs belong. The laptop's lxc talks to chug's LXD socket through an
# ssh tunnel (LXD_SOCKET), so `console` opens remote-viewer here, over the
# tunnel; the host's microphone and speakers go the same way (see Audio). The
# deb is still built on this machine.
#
# `installed` rather than `dictation`: it has the real parakeet backend and no
# virtual microphone to hide the real one. The VM is a copy, so the e2e VMs
# are never touched. Artifacts come from HEAD, not the working tree: the snap
# from a clean clone (e2e-tests/.run/try/src; the first build is a full
# snapcraft build, later ones are incremental) and the deb through sbuild.
# The deb gets PPA=1 versioning only when HEAD is on origin/main, which
# build-source.sh insists on; a branch commit can never be the PPA's, so the
# plain version cannot collide with it.
#
# Audio: qemu in the LXD snap has no pipewire or pulse audiodev, and the SPICE
# viewer `lxc console` starts runs under the lxd snap's confinement without
# access to the host's sound server. So the host's pipewire-pulse listens on
# the VM's bridge address (TCP, port 4714, loaded with pactl while a try VM
# runs) and the VM's pipewire tunnels a "Host microphone" source and "Host
# speakers" sink to it, the defaults there. Trade-off: while it runs, any other
# guest on that bridge can open the host's audio too (pipewire-pulse has no
# address ACL); nothing is exposed beyond the bridge and `down` unloads it.
#
# Remote audio: the host's pipewire-pulse also listens on 127.0.0.1:$TRY_REMOTE_PULSE_PORT
# (only loopback); an ssh session reverse-forwards that to chug's loopback and
# runs a small relay there, listening on the VM's bridge address, which is what
# the VM's pulse tunnels reach.
#
# Environment: TRY_HOST, TRY_MEMORY (4GiB), TRY_CPU (4), TRY_MIN_MEM_GIB (6) and
# TRY_MIN_DISK_GIB (15) are the available RAM and free disk below which
# nothing is started or built.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/.." && pwd)

MEMORY=${TRY_MEMORY:-4GiB}
CPU=${TRY_CPU:-4}
MIN_MEM=${TRY_MIN_MEM_GIB:-6}
MIN_DISK=${TRY_MIN_DISK_GIB:-15}

PULSE_PORT=4714
REMOTE_PULSE_PORT=${TRY_REMOTE_PULSE_PORT:-4715}
CHUG=192.168.1.101

die() { echo "try-desktop: $*" >&2; exit 1; }

usage() { sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; }

DESK=xubuntu REL=noble ACTION='' ONBOARD='' BLANK='' NAME='' HEAD_DEB='' HOST=${TRY_HOST:-}
SNAPS=()
while [ $# -gt 0 ]; do
    case $1 in
        --desktop) DESK=$2; shift 2 ;;
        --release) REL=$2; shift 2 ;;
        --host) HOST=$2; shift 2 ;;
        --onboard) ONBOARD=1; shift ;;
        --blank) BLANK=1; shift ;;
        --head) HEAD_DEB=1; shift ;;
        --snap) SNAPS+=("$2"); shift 2 ;;
        -h|--help) usage; exit 0 ;;
        onboard) ONBOARD=1; ACTION=$1; shift ;;
        blank) BLANK=1; ACTION=$1; shift ;;
        keep|reset|delete)
            ACTION=$1; shift
            if [ $# -gt 0 ] && [[ $1 != -* ]]; then NAME=$1; shift; fi ;;
        up|update|console|audio|down|status|list) ACTION=$1; shift ;;
        *) echo "unknown argument $1 (try --help)" >&2; exit 2 ;;
    esac
done
[ -n "$ACTION" ] || { usage >&2; exit 2; }
[ -z "$NAME" ] || BLANK=1
case $ACTION in keep|list) BLANK=1 ;; esac
[ -z "$ONBOARD" ] || [ -z "$BLANK" ] || die "--onboard and --blank are different VMs"
if [ -n "$NAME" ] && ! [[ $NAME =~ ^[a-z][a-z0-9-]*$ ]]; then die "state names are lowercase letters, digits and hyphens, starting with a letter"; fi
if [ -n "$ONBOARD$BLANK" ]; then HOST=${HOST:-$CHUG}; fi
[ "$HOST" != local ] || HOST=''
if [ -n "$HEAD_DEB${SNAPS[*]:-}" ] && [ "$ACTION" != onboard ]; then
    die "--head and --snap belong to onboard"
fi
if [ -n "$BLANK" ]; then
    case $ACTION in
        up|update|onboard) die "$ACTION is not for --blank: blank, reset, keep, list, console, audio, down, delete, status" ;;
    esac
fi
if [ -n "$ONBOARD" ]; then
    case $ACTION in
        reset) ACTION=onboard ;;
        up|update) die "$ACTION is for the VM of the up action; --onboard has onboard, which also resets" ;;
    esac
fi

# The LXD of another machine, through an ssh tunnel to its socket: every lxc
# call below, and lib.sh's, then runs there. The control socket lets a later
# call reuse the tunnel and `down`/`delete` close it.
TUNNEL_DIR=${XDG_RUNTIME_DIR:-/tmp}/myna-try-tunnel
HOST_SSH=(ssh -o ControlPath="$TUNNEL_DIR/ssh-%C" -o BatchMode=yes)
open_host() {
    [ -n "$HOST" ] || return 0
    mkdir -p "$TUNNEL_DIR"; chmod 700 "$TUNNEL_DIR"
    export LXD_SOCKET=$TUNNEL_DIR/lxd.sock
    if lxc list -f csv -c n </dev/null >/dev/null 2>&1; then return 0; fi
    rm -f "$LXD_SOCKET"
    "${HOST_SSH[@]}" -o ControlMaster=yes -o ExitOnForwardFailure=yes -fN \
        -L "$LXD_SOCKET:/var/snap/lxd/common/lxd/unix.socket" "$HOST" \
        || die "cannot open an ssh tunnel to $HOST"
    lxc list -f csv -c n </dev/null >/dev/null 2>&1 || die "$HOST's LXD does not answer through the tunnel"
}
close_host() { [ -z "$HOST" ] || "${HOST_SSH[@]}" -O exit "$HOST" >/dev/null 2>&1 || true; }
# A command on the machine the VMs are on.
on_host() { if [ -n "$HOST" ]; then "${HOST_SSH[@]}" "$HOST" "$@"; else bash -c "$*"; fi; }
open_host

# shellcheck source=e2e-tests/vm/lib.sh
source "$REPO/e2e-tests/vm/lib.sh"
TRY_DIR=$RUN_DIR/try

E2E_DESKTOP=$DESK
check_desktop
check_release "$REL"
BASE=$(vm_name "$REL")
TRY=myna-try-$DESK-$REL
[ -z "$ONBOARD" ] || TRY=myna-onboard-$DESK-$REL
[ -z "$BLANK" ] || TRY=myna-blank-$DESK-$REL
HEAD_SHA=$(git -C "$REPO" rev-parse HEAD)

exists() { lxc info "$TRY" >/dev/null 2>&1; }
running() { [ "$(lxc info "$TRY" 2>/dev/null | sed -n 's/^Status: //p')" = RUNNING ]; }

# Refuse to start or build with too little headroom: the host has run out of
# memory before.
guard() {
    local mem disk
    mem=$(on_host "free -g" | awk '/^Mem:/ {print $7}')
    disk=$(on_host "df -BG --output=avail /" | tail -1 | tr -dc '0-9')
    [ "$mem" -ge "$MIN_MEM" ] \
        || die "only $mem GiB of RAM is available, $MIN_MEM needed: stop other VMs or builds (TRY_MIN_MEM_GIB lowers the bar)"
    [ "$disk" -ge "$MIN_DISK" ] \
        || die "only $disk GiB free on /, $MIN_DISK needed: free some space (TRY_MIN_DISK_GIB lowers the bar)"
}

# The address the host's audio is offered on: the bridge the VM is on.
bridge_ip() {
    local net
    net=$(lxc query "/1.0/instances/$TRY" | jq -r '[.expanded_devices[] | select(.type == "nic") | .network][0]')
    lxc network get "$net" ipv4.address | cut -d/ -f1
}

# Another machine's VMs: the host's pulse server listens on loopback only, and
# an ssh session carries it to the VM's bridge on the other side.
RELAY_PY='import os, socket, sys, threading
ip, port, dst = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
def pipe(a, b):
    try:
        while d := a.recv(65536):
            b.sendall(d)
    except OSError:
        pass
    for x in (a, b):
        try:
            x.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
def serve(c):
    try:
        u = socket.create_connection(("127.0.0.1", dst))
    except OSError:
        c.close()
        return
    threading.Thread(target=pipe, args=(c, u), daemon=True).start()
    pipe(u, c)
l = socket.socket()
l.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
l.bind((ip, port))
l.listen()
while True:
    threading.Thread(target=serve, args=(l.accept()[0],), daemon=True).start()'
RELAY_PID=$TUNNEL_DIR/relay.pid

remote_audio_up() {
    ss -ltn | grep -q "127.0.0.1:$REMOTE_PULSE_PORT " \
        || pactl load-module module-native-protocol-tcp port="$REMOTE_PULSE_PORT" listen=127.0.0.1 >/dev/null
    if [ -s "$RELAY_PID" ] && kill -0 "$(cat "$RELAY_PID")" 2>/dev/null; then return 0; fi
    local ip; ip=$(bridge_ip)
    "${HOST_SSH[@]}" -O forward -R "$REMOTE_PULSE_PORT:127.0.0.1:$REMOTE_PULSE_PORT" "$HOST" \
        || die "cannot forward the host's audio to $HOST"
    # -tt: the relay gets a SIGHUP, and ends, when this ssh does.
    setsid "${HOST_SSH[@]}" -tt "$HOST" python3 -c "'$RELAY_PY'" "$ip" "$PULSE_PORT" "$REMOTE_PULSE_PORT" \
        >/dev/null 2>&1 </dev/null &
    echo $! >"$RELAY_PID"
}

remote_audio_down() {
    if [ -s "$RELAY_PID" ]; then
        kill "$(cat "$RELAY_PID")" 2>/dev/null || true
    fi
    rm -f "$RELAY_PID"
    pactl list short modules | awk -v p="port=$REMOTE_PULSE_PORT" '$2 == "module-native-protocol-tcp" && index($0, p) {print $1}' \
        | while read -r id; do pactl unload-module "$id"; done
}

host_audio_up() {
    command -v pactl >/dev/null || { echo "== no pactl: the VM gets no host audio" >&2; return 0; }
    [ -z "$HOST" ] || { remote_audio_up; return 0; }
    local ip; ip=$(bridge_ip)
    ss -ltn | grep -q "$ip:$PULSE_PORT " \
        || pactl load-module module-native-protocol-tcp port=$PULSE_PORT listen="$ip" >/dev/null
}

# Other try VMs may still use it.
host_audio_down() {
    lxc list "${TRY%%-"$DESK"-*}-" -f csv -c ns | grep -q RUNNING && return 0
    command -v pactl >/dev/null || return 0
    [ -z "$HOST" ] || { remote_audio_down; return 0; }
    pactl list short modules | awk -v p="port=$PULSE_PORT" '$2 == "module-native-protocol-tcp" && index($0, p) {print $1}' \
        | while read -r id; do pactl unload-module "$id"; done
}

# The VM's pipewire: a source and a sink tunnelled to the host's.
audio_setup() {
    local ip; ip=$(bridge_ip)
    local tmp; tmp=$(mktemp)
    cat > "$tmp" <<CONF
# Written by dev/try-desktop.sh: the host's audio over pulse TCP.
context.modules = [
  { name = libpipewire-module-pulse-tunnel
    args = {
      tunnel.mode = source
      pulse.server.address = "tcp:$ip:$PULSE_PORT"
${TRY_HOST_SOURCE:+      target.object = \"$TRY_HOST_SOURCE\"
}      node.name = "myna-host-mic"
      node.description = "Host microphone"
      priority.session = 3000
    }
    flags = [ nofail ]
  }
  { name = libpipewire-module-pulse-tunnel
    args = {
      tunnel.mode = sink
      pulse.server.address = "tcp:$ip:$PULSE_PORT"
${TRY_HOST_SINK:+      target.object = \"$TRY_HOST_SINK\"
}      node.name = "myna-host-speaker"
      node.description = "Host speakers"
      priority.session = 3000
    }
    flags = [ nofail ]
  }
]
CONF
    on_vm "$TRY" 'mkdir -p ~/.config/pipewire/pipewire.conf.d'
    lxc file push --uid 1000 --gid 1000 "$tmp" "$TRY/home/ubuntu/.config/pipewire/pipewire.conf.d/60-myna-host-audio.conf"
    rm -f "$tmp"
}

start_vm() {
    running && return 0
    guard
    host_audio_up
    lxc start "$TRY"
    wait_ready "$TRY"
    audio_levels
}

# The tunnels come up at volume 0 (measured on noble), which reads as "no speech".
audio_levels() {
    # shellcheck disable=SC2016 # expands in the VM
    on_vm "$TRY" 'for _ in $(seq 20); do
            pw-cli info myna-host-mic 2>/dev/null | grep -q "id:" && break; sleep 0.5
        done
        for n in myna-host-mic myna-host-speaker; do
            id=$(pw-cli info "$n" 2>/dev/null | awk "/^\tid:/ {print \$2; exit}")
            [ -n "$id" ] && wpctl set-volume "$id" 1.0 && wpctl set-mute "$id" 0
        done' || true
}

# The snap, from a clean clone of HEAD. Cached by commit.
build_snap() {
    local src=$TRY_DIR/src out=$TRY_DIR/myna.snap
    if [ -f "$out" ] && [ "$(cat "$out.head" 2>/dev/null)" = "$HEAD_SHA" ]; then
        echo "== snap: cached for ${HEAD_SHA:0:8}"
        return 0
    fi
    guard
    echo "== snap: building ${HEAD_SHA:0:8} (the first build is slow)"
    mkdir -p "$TRY_DIR"
    [ -d "$src/.git" ] || git clone -q --no-hardlinks "$REPO" "$src"
    git -C "$src" fetch -q --tags "$REPO" HEAD
    git -C "$src" checkout -q --detach -f "$HEAD_SHA"
    git -C "$src" clean -fdxq
    (cd "$src/myna-snap" && ./dev/prepare.sh >/dev/null && snapcraft pack)
    cp "$(find "$src/myna-snap" -maxdepth 1 -name 'myna_*_amd64.snap' -printf '%T@ %p\n' | sort -nr | sed -n '1s/^[^ ]* //p')" "$out"
    echo "$HEAD_SHA" > "$out.head"
}

# The same build on the VM host (heavy builds do not belong on a laptop that
# is somebody's desktop): HEAD is pushed to a bare repo there and sbuilt in a
# clean clone. The result comes back to the same cache.
build_deb_on_host() {
    local stage=$1; shift
    local rd=agent-try-onboard
    echo "== deb: building ${HEAD_SHA:0:8} for $REL on $HOST"
    on_host "test -d $rd/repo.git || { mkdir -p $rd && git clone -q --bare ~/Projects/myna $rd/repo.git; }"
    git -C "$REPO" push -q -f "$HOST:$rd/repo.git" HEAD:refs/heads/try --tags
    # shellcheck disable=SC2016 # expands on the host
    on_host "set -e; export PATH=\$HOME/.cargo/bin:\$HOME/.local/bin:\$PATH; cd ~/$rd
rm -rf src work && git clone -q repo.git src && git -C src checkout -q try && mkdir work
env SERIES=$REL $* src/myna-config-deb/build-source.sh ~/$rd/work >/dev/null
cd work/myna-config-*/ && TMPDIR=/var/tmp SBUILD_CONFIG=\$HOME/mt-build/sbuild-noproxy.pl \\
    sbuild --no-clean-source --no-run-lintian --build-dir=\$HOME/$rd/work ${SBUILD_ARGS:-} >../sbuild.log 2>&1 \\
    || { tail -40 ../sbuild.log >&2; exit 1; }" || die "building the deb on $HOST failed"
    rm -rf "$stage"; mkdir -p "$stage"
    scp -q "$HOST:$rd/work/myna-config_*_amd64.deb" "$stage/myna-config.deb"
    on_host "rm -rf $rd/src $rd/work"
    echo "$HEAD_SHA" > "$stage.head"
}

# The deb, sbuilt for the release. Cached by commit.
build_deb() {
    local stage=$TRY_DIR/deb-$REL${DEB_TAG:+-$DEB_TAG} out ppa=()
    out=$stage/myna-config.deb
    if [ -f "$out" ] && [ "$(cat "$stage.head" 2>/dev/null)" = "$HEAD_SHA" ]; then
        echo "== deb: cached for ${HEAD_SHA:0:8}"
        return 0
    fi
    guard
    if [ -n "${DEB_TAG:-}" ]; then
        # A flavour only: no ~<tag>N, which build-source.sh allows on main alone.
        ppa=("PPA_TAG=$DEB_TAG")
    elif git -C "$REPO" merge-base --is-ancestor HEAD origin/main 2>/dev/null; then
        ppa=(PPA=1)
    else
        echo "== deb: HEAD is not on origin/main, so no ~ppa1 version (the PPA cannot publish this commit)"
    fi
    if [ -n "$HOST" ]; then build_deb_on_host "$stage" "${ppa[@]}"; return; fi
    echo "== deb: building ${HEAD_SHA:0:8} for $REL"
    local work=$TRY_DIR/deb-work-$REL
    env SERIES="$REL" "${ppa[@]}" "$REPO/myna-config-deb/build-source.sh" "$work" >/dev/null
    # sbuild cleans the source on the host first, which needs the series'
    # toolchain; /tmp is a tmpfs here and a debuginfo build fills it.
    # shellcheck disable=SC2086 # SBUILD_ARGS is a word list, as for `make build-deb`
    (cd "$work"/myna-config-*/ && TMPDIR=/var/tmp sbuild --no-clean-source --build-dir="$work" ${SBUILD_ARGS:-})
    rm -rf "$stage"; mkdir -p "$stage"
    cp "$work"/myna-config_*_amd64.deb "$out"
    echo "$HEAD_SHA" > "$stage.head"
    rm -rf "$work"
}

connections() { lxc exec "$TRY" -- snap connections "$1" | awk 'NR > 1 && $2 != "-" && $3 != "-" {print $2, $3}' | sort; }

# Push the built artifacts into the running VM and restart what runs them.
install_artifacts() {
    local before after plug slot
    wait_snapd_idle "$TRY"
    lxc file push "$TRY_DIR/myna.snap" "$TRY/root/myna.snap"
    lxc file push "$TRY_DIR/deb-$REL${DEB_TAG:+-$DEB_TAG}/myna-config.deb" "$TRY/root/myna-config.deb"

    # A running HUD blocks the snap refresh (issue #38): stop it, and the
    # daemon that would bring it back.
    # shellcheck disable=SC2016 # expands in the VM
    on_vm "$TRY" 'systemctl --user stop snap.myna.myna.service
pkill -x myna-hud-host || true
pkill -x myna-hud || true
for _ in $(seq 20); do pgrep -x myna-hud >/dev/null || exit 0; sleep 0.5; done
echo "the HUD did not stop" >&2; exit 1'
    before=$(connections myna)
    lxc exec "$TRY" -- snap install --dangerous /root/myna.snap
    # A sideloaded snap is granted what the store would grant by default, but
    # not the connections the store install had; put back what is missing.
    after=$(connections myna)
    while read -r plug slot; do
        [ -n "$plug" ] || continue
        grep -qxF "$plug $slot" <<<"$after" || lxc exec "$TRY" -- snap connect "$plug" "$slot"
    done <<<"$before"

    local log
    log=$(lxc exec "$TRY" -- env DEBIAN_FRONTEND=noninteractive bash -c \
        'apt-get update -qq && apt-get install -y -qq --allow-downgrades /root/myna-config.deb' 2>&1) \
        || { echo "$log" >&2; die "installing the deb failed"; }
    lxc exec "$TRY" -- rm -f /root/myna.snap /root/myna-config.deb
    lxc config set "$TRY" user.myna-try.head "$HEAD_SHA"
}

# Restart the daemon and, on Xfce and Plasma, the HUD host (GNOME loads a new shell
# extension only at the next login).
restart_services() {
    # shellcheck disable=SC2016 # expands in the VM
    on_vm "$TRY" 'systemctl --user restart snap.myna.myna.service
for _ in $(seq 20); do systemctl --user is-active --quiet snap.myna.myna.service && exit 0; sleep 1; done
echo "daemon not active" >&2; exit 1'
    if [ "$DESK" != gnome ]; then
        # shellcheck disable=SC2016 # expands in the VM
        on_vm "$TRY" 'pkill -x myna-hud-host || true; pkill -x myna-hud || true
exe=$(sed -n "s/^Exec=//p" /etc/xdg/autostart/com.canonical.Myna.HudHost.desktop)
setsid -f $exe >/dev/null 2>&1 </dev/null'
    fi
}

report() {
    echo "== $TRY: $(lxc info "$TRY" | sed -n 's/^Status: //p')$([ -n "$BLANK" ] || echo ", built from $(lxc config get "$TRY" user.myna-try.head | cut -c1-8)")"
    if running; then
        lxc exec "$TRY" -- snap list 2>/dev/null | awk 'NR > 1 && $1 ~ /^myna/ {print "   snap", $1, $2, $4}' || true
        lxc exec "$TRY" -- dpkg-query -W myna-config 2>/dev/null | awk '{print "   deb", $1, $2}' || true
    fi
}

do_up() {
    if exists; then
        echo "== $TRY exists; starting it (update refreshes the artifacts, delete starts over)"
        start_vm; report; return
    fi
    guard
    snapshots "$BASE" 2>/dev/null | grep -qx installed || {
        echo "== $BASE has no installed snapshot: provisioning it first"
        "$REPO/e2e-tests/vm/provision.sh" --release "$REL" --desktop "$DESK"
    }
    build_snap
    build_deb
    echo "== creating $TRY from $BASE/installed"
    lxc copy "$BASE/installed" "$TRY" -c limits.memory="$MEMORY" -c limits.cpu="$CPU"
    start_vm
    audio_setup
    install_artifacts
    echo "== snapshotting fresh"
    stop_vm "$TRY"
    lxc snapshot "$TRY" fresh
    start_vm
    restart_services
    report
    echo "== next: dev/try-desktop.sh --desktop $DESK --release $REL console"
}

do_update() {
    exists || die "$TRY does not exist: run up"
    build_snap
    build_deb
    start_vm
    install_artifacts
    restart_services
    report
    [ "$DESK" != gnome ] || echo "== GNOME loads a changed shell extension at the next login"
}

do_console() {
    exists || die "$TRY does not exist: run up"
    command -v remote-viewer >/dev/null || die "remote-viewer is missing: sudo apt install virt-viewer"
    [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ] || die "no graphical session to open the window in"
    start_vm
    setsid -f lxc console "$TRY" --type=vga >/dev/null 2>&1 </dev/null
    echo "== console opened"
}

do_audio() {
    exists || die "$TRY does not exist: run up"
    start_vm
    host_audio_up
    audio_setup
    on_vm "$TRY" 'systemctl --user restart pipewire pipewire-pulse wireplumber'
    audio_levels
    on_vm "$TRY" 'wpctl status | sed -n "/^Audio/,/^Video/p" | grep -E "Host"'
}

do_reset() {
    exists || die "$TRY does not exist: run up"
    running && stop_vm "$TRY"
    lxc restore "$TRY" fresh
    start_vm
    restart_services
    report
    [ "$(lxc config get "$TRY" user.myna-try.head)" = "$HEAD_SHA" ] \
        || echo "== fresh predates HEAD (${HEAD_SHA:0:8}); update installs the current build"
}

# The onboarding VM needs something to dictate into and a login that polkit
# prompts accept: the desktop's own editor and the password ubuntu. The debs
# are kept in $TRY_DIR/apt-DESK-REL and pushed to the VM first (the link is
# slow), so only a first run downloads them. Idempotent: a snapshot made
# without them gets them on its next reset.
LOGIN_PASSWORD=ubuntu
EDITOR_PKG=
case $DESK in gnome) EDITOR_PKG=gnome-text-editor ;; kde) EDITOR_PKG=kate ;; xubuntu) EDITOR_PKG=mousepad ;; esac
ensure_tools() {
    local cache=$TRY_DIR/apt-$DESK-$REL log
    echo "ubuntu:$LOGIN_PASSWORD" | lxc exec "$TRY" -- chpasswd
    lxc exec "$TRY" -- dpkg -s "$EDITOR_PKG" >/dev/null 2>&1 && return 0
    echo "== installing $EDITOR_PKG"
    mkdir -p "$cache"
    if compgen -G "$cache/*.deb" >/dev/null; then
        lxc file push "$cache"/*.deb "$TRY/var/cache/apt/archives/"
    fi
    log=$(lxc exec "$TRY" -- env DEBIAN_FRONTEND=noninteractive bash -c \
        "apt-get update -qq && apt-get install -y -qq $EDITOR_PKG" 2>&1) \
        || { echo "$log" >&2; die "installing $EDITOR_PKG failed"; }
    local pulled
    pulled=$(mktemp -d "$TRY_DIR/pull.XXXXXX")
    lxc file pull -r "$TRY/var/cache/apt/archives" "$pulled/" >/dev/null
    cp "$pulled"/archives/*.deb "$cache/"
    rm -rf "$pulled"
}

# What the `onboard` snapshot was made from: a change in the request rebuilds.
onboard_spec() {
    local s f
    if [ -n "$HEAD_DEB" ]; then s=head-${HEAD_SHA:0:12}; else s=edge-ppa; fi
    for f in "${SNAPS[@]}"; do
        if [ "$f" = head ]; then s+=" snap-head-${HEAD_SHA:0:12}"; else s+=" $(basename "$f"):$(stat -c %s:%Y "$f")"; fi
    done
    echo "$s"
}

# The sideloaded snaps: `head` is the myna snap built from HEAD. The .comp
# files named <snap>+<component>.comp beside a snap go in with it.
sideload() {
    local f src comps
    for f in "${SNAPS[@]}"; do
        if [ "$f" = head ]; then build_snap; src=$TRY_DIR/myna.snap; else src=$f; fi
        [ -f "$src" ] || die "no such snap: $src"
        comps=("${src%.snap}"+*.comp)
        [ -e "${comps[0]}" ] || comps=()
        lxc file push "$src" "${comps[@]}" "$TRY/root/"
        lxc exec "$TRY" -- bash -c 'cd /root && snap install --dangerous "$@"' _ \
            "$(basename "$src")" "${comps[@]##*/}"
        lxc exec "$TRY" -- bash -c 'cd /root && rm -f "$@"' _ "$(basename "$src")" "${comps[@]##*/}"
    done
}

# Only the myna-config deb: HEAD's, or the edge PPA's.
install_deb_only() {
    wait_snapd_idle "$TRY"
    local log
    if [ -z "$HEAD_DEB" ]; then
        log=$(lxc exec "$TRY" -- env DEBIAN_FRONTEND=noninteractive bash -c \
            'add-apt-repository -y -u ppa:charles05/myna-edge && apt-get install -y -qq myna-config' 2>&1) \
            || { echo "$log" >&2; die "installing myna-config from the PPA failed"; }
    else
        lxc file push "$TRY_DIR/deb-$REL${DEB_TAG:+-$DEB_TAG}/myna-config.deb" "$TRY/root/myna-config.deb"
        log=$(lxc exec "$TRY" -- env DEBIAN_FRONTEND=noninteractive bash -c \
            'apt-get update -qq && apt-get install -y -qq --allow-downgrades /root/myna-config.deb' 2>&1) \
            || { echo "$log" >&2; die "installing the deb failed"; }
        lxc exec "$TRY" -- rm -f /root/myna-config.deb
    fi
}

# What onboarding will download, from the store's current answer: the blobs
# are made present in the host's shared snapd cache (reusing the e2e caches,
# fetching only what moved) and listed as "name revision sha3-384" lines.
SEED_DIR="\$HOME/.cache/myna-try/snapd-cache"
prime_cache() {
    on_host "mkdir -p $SEED_DIR && python3 - $SEED_DIR" <"$HERE/prime-snap-cache.py" \
        || die "priming the snap cache on ${HOST:-this machine} failed"
}

# The blobs in the VM's snapd cache, kept there by a unit: snapd's periodic
# cleanup drops even linked entries (e2e-tests/AGENTS.md), and a restored
# snapshot has no running shell loop. Settings still installs through the
# store path; snapd finds the blob by the hash the store names, so only the
# bytes come from here, and a moved revision is a miss and a real download.
seed_cache() {
    local blobs=$1 b files=()
    while read -r _ _ b; do files+=("$SEED_DIR/$b"); done <<<"$blobs"
    on_host "lxc exec $TRY -- mkdir -p /var/lib/snapd/cache /var/cache/e2e-blobs \
        && lxc file push ${files[*]} $TRY/var/cache/e2e-blobs/"
    on_host "lxc exec $TRY -- tee /usr/local/sbin/e2e-blobs-relink.sh >/dev/null" <<'RELINK'
#!/bin/sh
while :; do
    for f in /var/cache/e2e-blobs/*; do
        [ -e "/var/lib/snapd/cache/${f##*/}" ] || ln "$f" /var/lib/snapd/cache/
    done
    sleep 1
done
RELINK
    on_host "lxc exec $TRY -- tee /etc/systemd/system/e2e-blobs-relink.service >/dev/null" <<'UNIT'
[Unit]
Description=Keep the seeded snapd download cache in place

[Service]
ExecStart=/bin/sh /usr/local/sbin/e2e-blobs-relink.sh

[Install]
WantedBy=multi-user.target
UNIT
    lxc exec "$TRY" -- systemctl enable --now e2e-blobs-relink.service >/dev/null 2>&1
}

do_onboard() {
    local want t0=$SECONDS blobs
    blobs=$(prime_cache)
    want="$(onboard_spec) blobs-$(awk '{print $3}' <<<"$blobs" | sha256sum | cut -c1-12)"
    if exists && snapshots "$TRY" | grep -qx onboard \
        && [ "$(lxc config get "$TRY" user.myna-try.onboard)" = "$want" ]; then
        echo "== $TRY: restoring onboard"
        running && stop_vm "$TRY"
        lxc restore "$TRY" onboard
        start_vm
        ensure_tools
        report
        echo "== reset in $((SECONDS - t0)) s: login ubuntu/$LOGIN_PASSWORD, editor $EDITOR_PKG: next: dev/try-desktop.sh --desktop $DESK --release $REL --onboard console"
        return
    fi
    if exists; then echo "== $TRY was made from something else: starting over"; lxc delete --force "$TRY"; fi
    guard
    snapshots "$BASE" 2>/dev/null | grep -qx bare \
        || die "$BASE has no bare snapshot${HOST:+ on $HOST}: provision it first (e2e-tests/vm/provision.sh)"
    [ -z "$HEAD_DEB" ] || { DEB_TAG=edge; build_deb; }
    echo "== creating $TRY from $BASE/bare"
    lxc copy "$BASE/bare" "$TRY" ${E2E_POOL:+-s "$E2E_POOL"} -c limits.memory="$MEMORY" -c limits.cpu="$CPU"
    start_vm
    audio_setup
    install_deb_only
    seed_cache "$blobs"
    sideload
    ensure_tools
    echo "== snapshotting onboard"
    stop_vm "$TRY"
    lxc config set "$TRY" user.myna-try.onboard "$want"
    lxc snapshot "$TRY" onboard
    start_vm
    report
    echo "== ready in $((SECONDS - t0)) s: login ubuntu/$LOGIN_PASSWORD, editor $EDITOR_PKG: next: dev/try-desktop.sh --desktop $DESK --release $REL --onboard console"
}

# The blank slate: bare, no Myna, the seeded snapd cache, and the audio.
do_blank() {
    local t0=$SECONDS blobs
    if exists; then
        echo "== $TRY exists; starting it as it is (reset takes it back to blank)"
        start_vm; report; return
    fi
    guard
    snapshots "$BASE" 2>/dev/null | grep -qx bare \
        || die "$BASE has no bare snapshot${HOST:+ on $HOST}: provision it first (e2e-tests/vm/provision.sh)"
    blobs=$(prime_cache)
    echo "== creating $TRY from $BASE/bare"
    lxc copy "$BASE/bare" "$TRY" ${E2E_POOL:+-s "$E2E_POOL"} -c limits.memory="$MEMORY" -c limits.cpu="$CPU"
    start_vm
    audio_setup
    seed_cache "$blobs"
    echo "== snapshotting blank"
    stop_vm "$TRY"
    lxc snapshot "$TRY" blank
    start_vm
    report
    echo "== blank in $((SECONDS - t0)) s: next: dev/try-desktop.sh --desktop $DESK --release $REL --blank console"
}

kept_name() { echo "$TRY--$1"; }

# The saved states: stopped copies of the VM.
do_list() {
    exists && echo "== $TRY: $(lxc info "$TRY" | sed -n 's/^Status: //p')" || echo "== $TRY does not exist"
    local n
    lxc list "$TRY--" -f csv -c n </dev/null | while read -r n; do
        [ -n "$n" ] || continue
        echo "   ${n#"$TRY"--}  (reset ${n#"$TRY"--})"
    done
}

do_keep() {
    [ -n "$NAME" ] || die "keep needs a name"
    exists || die "$TRY does not exist: run blank"
    local k t0=$SECONDS was=''
    k=$(kept_name "$NAME")
    running && was=1
    [ -z "$was" ] || stop_vm "$TRY"
    lxc delete --force "$k" 2>/dev/null || true
    lxc copy "$TRY" "$k" ${E2E_POOL:+-s "$E2E_POOL"}
    [ -z "$was" ] || start_vm
    echo "== kept as $NAME in $((SECONDS - t0)) s: reset $NAME returns to it"
}

do_reset_blank() {
    local t0=$SECONDS k
    if [ -z "$NAME" ]; then
        exists || { do_blank; return; }
        running && stop_vm "$TRY"
        lxc restore "$TRY" blank
    else
        k=$(kept_name "$NAME")
        lxc info "$k" >/dev/null 2>&1 || die "no saved state $NAME (list shows them)"
        if exists; then running && stop_vm "$TRY"; lxc delete --force "$TRY"; fi
        lxc copy "$k" "$TRY" ${E2E_POOL:+-s "$E2E_POOL"}
    fi
    start_vm
    report
    echo "== reset to ${NAME:-blank} in $((SECONDS - t0)) s"
}

do_delete_blank() {
    if [ -n "$NAME" ]; then
        lxc delete --force "$(kept_name "$NAME")" 2>/dev/null || true
        echo "== state $NAME deleted"
    else
        lxc delete --force "$TRY" 2>/dev/null || true
        host_audio_down; close_host
        echo "== $TRY deleted (kept states stay: list, delete NAME)"
    fi
}

case $ACTION in
    blank) do_blank ;;
    keep) do_keep ;;
    list) do_list ;;
    reset) if [ -n "$BLANK" ]; then do_reset_blank; else do_reset; fi ;;
    delete) if [ -n "$BLANK" ]; then do_delete_blank; else
            lxc delete --force "$TRY" 2>/dev/null || true; host_audio_down; close_host; echo "== $TRY deleted"; fi ;;
    onboard) do_onboard ;;
    up) do_up ;;
    update) do_update ;;
    console) do_console ;;
    audio) do_audio ;;
    down) if running; then stop_vm "$TRY"; fi; host_audio_down; close_host; echo "== $TRY stopped" ;;
    status) exists && report || echo "== $TRY does not exist" ;;
esac
