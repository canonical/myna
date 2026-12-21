#!/bin/bash
# Lab probe: the HUD host and a real logout. Push myna-config:myna-hud-host,
# fake-daemon.py, desktop-lib.sh and hud-stub.sh.
# The host runs a stand-in HUD and captions window beside the fake daemon,
# the desktop session is logged out, and the host must leave once the display
# has not returned for the 30 s it waits, not hold the session's end up.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
chmod +x hud-stub.sh
# What the desktop's autostart gives the host: the graphical session's id.
XDG_SESSION_ID=$(loginctl show-user "$USER" -p Display --value)
export XDG_SESSION_ID
fake_daemon || exit 1
MYNA_HUD_BINARY=$PWD/hud-stub.sh MYNA_CAPTIONS_BINARY=$PWD/hud-stub.sh setsid ./myna-hud-host > out/host.log 2>&1 &
host_up() { pgrep -x myna-hud-host >/dev/null && [ "$(pgrep -fc hud-stub.sh)" -ge 1 ]; }
for _ in $(seq 40); do host_up && break; sleep 0.25; done
expect "the host runs its HUD" host_up
if [ "$LAB_DESKTOP" = kde ]; then
    gdbus call --session --dest org.kde.Shutdown --object-path /Shutdown --method org.kde.Shutdown.logout >/dev/null
else
    xfce4-session-logout --logout --fast
fi
echo "session $XDG_SESSION_ID: $(grep STATE= /run/systemd/sessions/"$XDG_SESSION_ID" 2>/dev/null)"
t0=$(date +%s)
host_gone() { ! pgrep -x myna-hud-host >/dev/null; }
for _ in $(seq 120); do host_gone && break; sleep 0.5; done
took=$(($(date +%s) - t0))
echo "the host left $took s after the logout"
expect "the host left with the session, within 45 s" host_gone
[ "$took" -le 45 ] || FAILED=$((FAILED + 1))
cat out/host.log
verdict
