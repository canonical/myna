#!/usr/bin/env bash
# Provision a desktop LXD VM (GNOME, or --desktop xubuntu|kde) for
# the Myna Settings e2e suites, from the release's Ubuntu cloud image. Ends
# with the VM stopped and snapshots that mirror the states the suites
# declare:
#
#   bare             desktop up, no myna snaps, no user-daemons flag
#   components-only  flag on, myna + myna-parakeet installed from latest/edge
#                    (E2E_BACKEND_CHANNEL: the channel CI's suites use),
#                    backend not connected
#   installed        components-only plus myna-whisper (a second backend to
#                    switch to), myna:backend connected to parakeet and the
#                    daemon restarted; on Plasma also IBus as KWin's input
#                    method, as onboarding leaves it
#   localized        installed plus the Swedish language pack, which
#                    translates snap's own output, and the Simplified
#                    Chinese one, whose speakers get another model
#   rig              localized plus the dictation suite's rig: a virtual
#                    PipeWire microphone and GTK4 for the field fixture
#   translation      rig plus myna-translation and its English to Spanish and
#                    German pairs, installed and not connected: what the
#                    suites that translate would each install (37 s)
#   dictation        rig plus the fake backend snap (a scripted transcript)
#                    connected to myna:backend. Needs the snap built: `make
#                    snap-fake`, or E2E_FAKE_SNAP=PATH; without it the stage
#                    is skipped.
#
# Everything up to `translation` is independent of the tree under test, and
# is what image.sh publishes; `dictation` is the only stage that is not. It
# is built on `translation` and removes it again.
#
# run-suite.sh copies one per suite and leaves the VM itself untouched;
# reprovision on a new edge revision or a stale image with --force.
#
# refresh.sh brings the snapshots of an existing VM up to date.
#
# Usage: provision.sh --release noble|resolute|stonking [--desktop gnome|xubuntu|kde] [--force]
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=e2e-tests/vm/lib.sh
source "$HERE/lib.sh"

RELEASE='' FORCE=''
while [ $# -gt 0 ]; do
    case $1 in
        --release) RELEASE=$2; shift 2 ;;
        --desktop) E2E_DESKTOP=$2; shift 2 ;;
        --force) FORCE=1; shift ;;
        -h|--help) sed -n '2,32p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
done
check_release "$RELEASE"
check_desktop
VM=$(vm_name "$RELEASE")

[ -z "$FORCE" ] || lxc delete --force "$VM" 2>/dev/null || true
APT_PROXY=$(apt_proxy)

# The proxy only helps provisioning: a suite's copy must not keep a proxy
# that may not be reachable from where it runs.
proxy_on() {
    [ -z "$APT_PROXY" ] || on_vm "$VM" "printf 'Acquire::http::Proxy \"%s\";\n' '$APT_PROXY' | sudo tee /etc/apt/apt.conf.d/99e2e-proxy >/dev/null"
}
proxy_off() { on_vm "$VM" 'sudo rm -f /etc/apt/apt.conf.d/99e2e-proxy'; }

# Stages that install from the store start from the blobs an earlier run
# downloaded (snapd's own cache keeps five entries, so seeding relinks them),
# and drop them again so no snapshot carries them. A snap that moved on the
# store downloads as before.
seed_cache() {
    case $1 in components-only|installed) snapd_cache_seed "$VM" ;; esac
}
# Before the save pulls the cache back: only what the stage downloaded anew.
unseed_cache() {
    local names
    case $1 in components-only|installed) ;; *) return 0 ;; esac
    [ -n "$(find "$SNAPD_CACHE" -type f 2>/dev/null | head -1)" ] || return 0
    names=$(cd "$SNAPD_CACHE" && printf '%s ' *)
    lxc exec "$VM" -- sh -c "rm -rf /var/cache/e2e-blobs; cd /var/lib/snapd/cache && rm -f $names"
}
drop_cache() { lxc exec "$VM" -- sh -c 'rm -f /var/lib/snapd/cache/*'; }

if ! lxc info "$VM" >/dev/null 2>&1; then
    echo "== $VM: first boot installs the desktop (cloud-init)"
    # E2E_POOL: a copy-on-write pool (zfs, btrfs) when the default is `dir`,
    # where every per-suite copy is a full copy of the disk.
    lxc init "$(image "$RELEASE")" "$VM" --vm ${E2E_POOL:+-s "$E2E_POOL"} \
        -c limits.cpu="$E2E_VM_CPUS" -c limits.memory="$E2E_VM_MEMORY" -d root,size=20GiB \
        -c cloud-init.user-data="$(user_data)"
fi
# The display manager only starts from the next boot, the first stage's. A
# run that died before that stage finishes the first boot here.
if ! snapshots "$VM" | grep -qx bare; then
    lxc start "$VM" 2>/dev/null || true
    wait_booted "$VM"
    # A suite's copy is a new instance to cloud-init, which would run the
    # whole user-data again.
    lxc exec "$VM" -- touch /etc/cloud/cloud-init.disabled
    stop_vm "$VM"
fi

# A failed earlier run may have left it up.
lxc stop --force "$VM" 2>/dev/null || true

# One stage: boot, run the stage's commands, stop, snapshot.
stage() {
    local name=$1 script=$2 prepare=${3:-}
    snapshots "$VM" | grep -qx "$name" && return 0
    echo "== $(date +%T) stage $name"
    lxc start "$VM"
    wait_ready "$VM"
    wait_snapd_idle "$VM"
    [ -z "$prepare" ] || "$prepare"
    seed_cache "$name"
    proxy_on
    on_vm "$VM" "set -e; $script"
    wait_snapd_idle "$VM"
    proxy_off
    unseed_cache "$name"
    snapd_cache_save "$VM"
    drop_cache
    stop_vm "$VM"
    lxc snapshot "$VM" "$name"
}

# E2E_UPGRADE=1 (refresh.sh) makes the first snapshot an upgraded machine.
BARE=true
if [ -n "${E2E_UPGRADE:-}" ]; then
    # shellcheck disable=SC2016 # expands in the VM
    BARE='export DEBIAN_FRONTEND=noninteractive
    APT="sudo -E apt-get -o DPkg::Lock::Timeout=600 -o Dpkg::Options::=--force-confold -q"
    $APT update
    $APT full-upgrade -y
    $APT autoremove -y
    $APT clean
    sudo snap refresh --unhold || true
    sudo snap refresh || true'
fi
stage bare "$BARE"
# The channel the backends in the image come from: CI's images are built from
# the one the suites refresh to (latest/edge/main), so a shard has little to
# refresh. Locally the release channel, as before.
CHANNEL=${E2E_BACKEND_CHANNEL:-latest/edge}
stage components-only "
    sudo snap set system experimental.user-daemons=true
    sudo snap install --channel=$CHANNEL myna
    sudo snap install --channel=$CHANNEL myna-parakeet"
# What Settings runs to make IBus KWin's input method; Xfce and GNOME have one.
# With IBus already KWin's, `ibus start` waits out its timeout; and it exits 1
# now and then when the session bus is still coming up, so it is tried again.
IM_ON=''
[ "$E2E_DESKTOP" != kde ] || IM_ON='ibus_up() { pgrep -u 1000 -x ibus-daemon >/dev/null; }
    for _ in 1 2 3; do ibus_up || timeout 60 ibus start --type kde-wayland; ibus_up && break; sleep 2; done
    ibus_up'
stage installed "
    sudo snap install --channel=$CHANNEL myna-whisper
    sudo snap connect myna:backend myna-parakeet:provider
    systemctl --user restart snap.myna.myna.service
    systemctl --user is-active snap.myna.myna.service
    $IM_ON"
stage localized '
    sudo apt-get update -q
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q \
        language-pack-sv-base language-pack-zh-hans-base'

# The fake backend is a snap built from fake-snap/ (snapcraft, a few minutes),
# so provisioning does not build it: the newest build in the tree, or
# E2E_FAKE_SNAP.
FAKE_SNAP=${E2E_FAKE_SNAP:-$(find "$HERE/../../fake-snap" -maxdepth 1 -name 'myna-fake-backend_*_amd64.snap' -printf '%T@ %p\n' | sort -nr | sed -n '1s/^[^ ]* //p')}
push_fake_snap() { lxc file push --uid 1000 --gid 1000 "$FAKE_SNAP" "$VM/home/ubuntu/myna-fake-backend.snap"; }
# The rig's packages and PipeWire microphone need nothing from the tree, so
# they sit before the fake backend and ship in the published image.
# shellcheck disable=SC2016 # expands in the VM
stage rig '
    sudo apt-get update -qq
    sudo apt-get install -y gir1.2-gtk-4.0
    # The clips the dictation suites synthesize (choices, choices-steps-*).
    sudo apt-get install -y espeak-ng
    # The HUD and captions binaries a lab probe pushes link it. The noble
    # archive has none, and no HUD or captions runs there.
    sudo apt-get install -y libgtk4-layer-shell0 || [ "$(lsb_release -cs)" = noble ]
    # A null sink whose monitor, through a loopback, is a source of the class
    # a real microphone has: the default input, so the daemon captures what
    # the suite plays to the sink. Neither node pauses when idle (a paused
    # virtual node hands out an empty stream).
    sudo install -D -m644 /dev/stdin /etc/pipewire/pipewire.conf.d/50-myna-e2e-mic.conf <<CONF
context.objects = [
  { factory = adapter
    args = {
      factory.name                    = support.null-audio-sink
      node.name                       = "myna-e2e-speaker"
      node.description                = "Myna e2e speaker"
      media.class                     = Audio/Sink
      audio.position                  = [ FL FR ]
      node.pause-on-idle              = false
      session.suspend-timeout-seconds = 0
    }
  }
]
context.modules = [
  { name = libpipewire-module-loopback
    args = {
      capture.props = {
        node.name           = "myna-e2e-mic.input"
        node.passive        = true
        target.object       = "myna-e2e-speaker"
        stream.capture.sink = true
      }
      playback.props = {
        node.name                       = "myna-e2e-mic"
        node.description                = "Myna e2e microphone"
        media.class                     = Audio/Source
        audio.position                  = [ FL FR ]
        node.pause-on-idle              = false
        session.suspend-timeout-seconds = 0
      }
    }
  }
]
CONF
    # Linger starts PipeWire before the login session, when RTKit grants it
    # nothing, so its graph often ran SCHED_OTHER and dropped audio. The
    # group makes it realtime through the rlimits PipeWire ships instead.
    sudo usermod -aG pipewire ubuntu
    systemctl --user restart pipewire pipewire-pulse wireplumber'

stage translation "
    sudo snap install --channel=$CHANNEL myna-translation
    sudo snap install --channel=$CHANNEL myna-translation+model-translate-en-es
    sudo snap install --channel=$CHANNEL myna-translation+model-translate-en-de"

if [ -n "$FAKE_SNAP" ]; then
    stage dictation '
    # Built on the translation stage; the dictation suites expect it absent.
    ! snap list myna-translation >/dev/null 2>&1 || sudo snap remove --purge myna-translation
    sudo snap install --dangerous myna-fake-backend.snap
    rm myna-fake-backend.snap
    sudo snap disconnect myna:backend
    sudo snap connect myna:backend myna-fake-backend:provider
    systemctl --user restart snap.myna.myna.service
    systemctl --user is-active snap.myna.myna.service' push_fake_snap
else
    echo "== no fake backend snap (make snap-fake, or E2E_FAKE_SNAP): skipping stage dictation"
fi

echo "== $(date +%T) $VM provisioned; snapshots:"
snapshots "$VM"
