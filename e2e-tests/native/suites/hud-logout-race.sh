#!/usr/bin/env bash
# desktops: gnome
# opt-in
# Enabling the Shell extension starts its renderer; a session that ends in
# that window must not take the Shell down. Each round loads the extension in
# a running Shell (the image has disable-user-extensions on), stops gdm3 after
# a delay that sweeps the spawn window, and counts the Shell's crashes; the
# next login starts clean. ROUNDS (default 50) sets the count. LATE=1 holds the
# daemon stopped through the stop, so the extension's answer from it, and the
# spawn it starts, arrive while the session is going down, as on a slow guest.
#
# Run it by name: native/run.sh --release resolute --desktop gnome ... hud-logout-race
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/../../suites/lib.sh"

UUID=myna-shell@canonical.com
ROUNDS=${ROUNDS:-50} LATE=${LATE:-}
DELAYS=(0 0.01 0.02 0.03 0.04 0.05 0.06 0.08 0.1 0.15 0.2 0.3)
[ -z "$LATE" ] || DELAYS=(0.06 0.07 0.08 0.09 0.1 0.11 0.12 0.14)
BUS='unix:path=/run/user/1000/bus'
# shellcheck disable=SC2016 # expands in the VM
SET='runuser -u ubuntu -- env DBUS_SESSION_BUS_ADDRESS='$BUS' gsettings set org.gnome.shell'

# in_vm SCRIPT: root in the VM.
in_vm() { lxc exec "$VM" -- bash -c "$1" </dev/null; }
# shell_up: the new session's Shell answers on the bus.
shell_up() {
    for _ in $(seq 60); do
        in_vm "pgrep -u ubuntu -x gnome-shell >/dev/null && runuser -u ubuntu -- env DBUS_SESSION_BUS_ADDRESS=$BUS gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.freedesktop.DBus.Peer.Ping" >/dev/null 2>&1 && return 0
        sleep 2
    done
    return 1
}

echo "-- 1. the extension is enabled, loaded only by the round"
in_vm "$SET enabled-extensions \"['$UUID']\" && $SET disable-user-extensions true"
crashes=0 spawned=0
for i in $(seq "$ROUNDS"); do
    d=${DELAYS[$(((i - 1) % ${#DELAYS[@]}))]}
    shell_up || { echo "FAIL: round $i: no Shell to start from"; FAILED=1; break; }
    out=$(in_vm "
        mark=\$(date '+%F %T')
        dpid=\$(pgrep -u ubuntu -x myna-desktop)
        [ -z '$LATE' ] || kill -STOP \$dpid
        $SET disable-user-extensions false
        [ -z '$LATE' ] || sleep 0.1
        if [ -n '$LATE' ]; then systemctl stop gdm3 & sleep $d; kill -CONT \$dpid; wait; else sleep $d; systemctl stop gdm3; fi
        for _ in \$(seq 60); do loginctl list-sessions --no-legend | awk '\$3 == \"ubuntu\" {print \$1}' | while read -r s; do loginctl show-session \$s -p Class --value; done | grep -qx user || break; sleep 1; done
        runuser -u ubuntu -- journalctl --user --since \"\$mark\" --no-pager -o cat > /tmp/round.log 2>&1
        grep -c 'GNOME Shell crashed' /tmp/round.log
        grep -c 'launched renderer' /tmp/round.log
        $SET disable-user-extensions true
        systemctl start gdm3")
    crashed=$(sed -n 1p <<<"$out") launched=$(sed -n 2p <<<"$out")
    spawned=$((spawned + ${launched:-0}))
    echo "round $i: stop $d s, renderer launched: ${launched:-0}, crashed: ${crashed:-0}"
    if [ "${crashed:-0}" != 0 ]; then
        crashes=$((crashes + 1))
        echo "round $i (stop ${d}s after enabling): Shell crashed"
        in_vm "grep -B3 -A12 'GNOME Shell crashed' /tmp/round.log | cut -c1-200" | sed 's/^/  | /'
    fi
done
echo "rounds: $ROUNDS, crashes: $crashes, renderers launched: $spawned"
if [ "$crashes" = 0 ]; then echo "PASS: the Shell never crashed"; else echo "FAIL: the Shell crashed $crashes times"; FAILED=1; fi
suite_status
