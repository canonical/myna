#!/bin/bash
# The NVIDIA suite of the Testflinger nightly, run as root from a checkout on
# the NVIDIA machine after gpu-prepare.sh and a reboot: whisper and parakeet
# on their gpu-nvidia engines with the HUD up, dictating through a virtual
# microphone, under the AppArmor denial gate (gpu-denials.sh). A CPU fallback,
# a down HUD or a dictation that is not typed fails it. Results land in out/.
set -eux
HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
lab_setup
nvidia-smi || {
    uname -r
    dpkg -l 'linux-modules-nvidia*' 'nvidia-driver*' | grep '^ii' || true
    modprobe -v nvidia || true
    dmesg | grep -i -E 'nvidia|nvrm' | tail -30 || true
    mokutil --sb-state || true
    exit 1
}

U=ubuntu
uid=$(id -u "$U")
RT=/run/user/$uid
user() { sudo -u "$U" env XDG_RUNTIME_DIR="$RT" DBUS_SESSION_BUS_ADDRESS="unix:path=$RT/bus" "$@"; }

# A user manager and a headless Wayland compositor for the HUD. The daemon is
# started by that manager, so the session must exist before the snaps.
loginctl enable-linger "$U"
systemctl start "user@$uid.service"
for _ in $(seq 30); do [ -S "$RT/bus" ] && break; sleep 1; done
# The dictation indicator on GNOME is this tree's Shell extension, which hosts
# the HUD; the image has no packaged one. Enabled before the Shell starts.
EXT=/usr/local/share/gnome-shell/extensions/myna-shell@canonical.com
mkdir -p "$EXT"
cp -r "$HERE"/../../extensions/myna-shell/. "$EXT"/
rm -rf "$EXT/test"
user gsettings set org.gnome.shell enabled-extensions "['myna-shell@canonical.com']"
user systemd-run --user --unit=lab-shell gnome-shell --headless --wayland --no-x11 --virtual-monitor 1600x1000
for _ in $(seq 60); do [ -S "$RT/wayland-0" ] && break; sleep 1; done
[ -S "$RT/wayland-0" ] || { user journalctl --user -u lab-shell --no-pager || true; echo "no Wayland compositor" >&2; exit 1; }
user systemctl --user set-environment WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME
user systemctl --user start pipewire.socket pipewire-pulse.socket wireplumber.service

snap set system experimental.user-daemons=true
snap install --channel=latest/edge/main myna

W=$HERE/out
rc=0
for engine in ${GPU_ENGINES:-whisper parakeet}; do
    case $engine in
    whisper) timeout 2400 snap install --channel=latest/edge/main myna-whisper+gpu-nvidia+model-tiny ;;
    parakeet) timeout 2400 snap install --channel=latest/edge/main myna-parakeet+gpu-nvidia+model-parakeet-fp32 ;;
    esac
    gate=/home/$U/gpu-gate
    user mkdir -p "$gate"
    # A stuck leg ends here, not at the job's 3 h limit, and says where it was.
    user timeout --kill-after=30 "${GATE_SECS:-1800}" env GATE_DIR="$gate" GATE_TYPED=0 "$HERE/gpu-denials.sh" "$engine" || {
        leg=$?
        rc=1
        if [ "$leg" = 124 ] || [ "$leg" = 137 ]; then
            {
                echo "gate leg $engine timed out (rc $leg); what it was doing:"
                ps -eo pid,ppid,user,stat,wchan:24,etime,args --sort=start_time | tail -n 60
                timeout 20 nvidia-smi || echo "nvidia-smi: rc $?"
                journalctl -u "snap.myna-$engine.server.service" --no-pager -n 80 || true
                user journalctl --user --no-pager -o cat -n 80 || true
                dmesg | tail -n 40 || true
            } >"$W/$engine.timeout.out" 2>&1
        fi
    }
    # job.yaml collects out/*.out.
    cp "$gate/$engine.log" "$W/$engine.gate.out" || true
    cp "$gate/$engine.journal" "$W/$engine.journal.out" || true
    cp "$gate/$engine.server.log" "$W/$engine.server.out" || true
    snap remove --purge "myna-$engine"
done

lab_denials
exit "$rc"
