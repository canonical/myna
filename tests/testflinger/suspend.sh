#!/bin/bash
# Does a dictation survive a real suspend to RAM? Run as root from a checkout
# on a resolute lab machine, beside continuity.sh and with its setup: the
# latest/edge/main snaps, a session for the lab user. suspend.py dictates
# through a virtual microphone, puts the machine to sleep mid-speech with
# `rtcwake -m mem -s 20`, and judges what the daemon typed and whether the
# next dictation works. The kernel log and suspend_stats say whether it slept
# and which kind (deep is S3, s2idle is not). Never nightly: a machine that
# does not wake needs the lab's hands. Results land in out/.
set -eux
HERE=$(cd "$(dirname "$0")" && pwd)
U=${SUDO_USER:-ubuntu}
UID_=$(id -u "$U")
mkdir -p "$HERE/out"
cd "$HERE/out"

as_user() {
    sudo -u "$U" env XDG_RUNTIME_DIR="/run/user/$UID_" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$UID_/bus" "$@"
}

# Laptops default to s2idle; S3 is what the ticket means, when the firmware has it.
if grep -qw deep /sys/power/mem_sleep; then echo deep > /sys/power/mem_sleep; fi
{
    echo "mem_sleep: $(cat /sys/power/mem_sleep)"
    echo "state: $(cat /sys/power/state)"
    echo "rtc: $(echo /sys/class/rtc/*)"
    echo "kernel: $(uname -r)"
    grep -m1 PRETTY_NAME /etc/os-release
    cat /sys/class/dmi/id/product_name 2>/dev/null || true
    rtcwake -m show 2>&1 || true
} | tee machine.out

DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \
    pipewire wireplumber ibus xdg-desktop-portal rtkit polkitd python3-gi gir1.2-ibus-1.0
# Not the pipewire group: its rlimits would hand the daemon SCHED_FIFO
# itself, a path no desktop user's daemon takes (they get rtkit's RR 20).
usermod -aG audio "$U"
cat > /etc/polkit-1/rules.d/50-myna-continuity.rules <<EOF
polkit.addRule(function(action, subject) {
    if (action.id.indexOf("org.freedesktop.RealtimeKit1.") == 0 && subject.user == "$U")
        return polkit.Result.YES;
});
EOF
# Without a display the portal's GTK backend dies and the frontend hangs
# waiting for it; with none configured it serves its own portals, Realtime
# among them.
sudo -u "$U" mkdir -p "/home/$U/.config/xdg-desktop-portal"
printf '[preferred]\ndefault=none\n' | sudo -u "$U" tee "/home/$U/.config/xdg-desktop-portal/portals.conf" >/dev/null
loginctl enable-linger "$U"
# The user manager takes the new groups only when it starts again.
systemctl restart "user@$UID_.service"

snap set system experimental.user-daemons=true
snap install --channel=latest/edge/main myna
snap install --channel=latest/edge/main myna-whisper+model-tiny
myna-whisper.whisper use-engine --auto --assume-yes --no-restart
myna-whisper.whisper use-model tiny --assume-yes
snap connect myna:backend myna-whisper:provider

# The virtual microphone is suspend.py's; the sleep needs the snap's
# daemon and PipeWire as they are.
rc=0
as_user python3 -I "$HERE/suspend.py" 2>&1 | tee suspend.out
rc=${PIPESTATUS[0]}
journalctl -b --no-pager "_UID=$UID_" _SYSTEMD_USER_UNIT=snap.myna.myna.service > daemon.log
journalctl -k -b --no-pager > kernel.out
grep -E 'PM: |suspend' kernel.out | tail -n 40 || true
[ "$rc" = 0 ]

journalctl -b --no-pager > journal.log
python3 -I "$HERE/../lib/apparmor_denials.py" journal.log > apparmor.out || { cat apparmor.out; exit 1; }
cat apparmor.out
