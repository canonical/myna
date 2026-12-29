#!/bin/bash
# Lab probe (Xfce noble, Flatpak 1.14): which launches of the app's daemon get
# the session bus. A user starts the app with `flatpak run APP` (a terminal, the
# .desktop Exec line), not by D-Bus activation.
# Push: flatpak-lib.sh myna-desktop. Run with BINS="bin=myna-desktop:myna-desktop"
#       FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086,SC2329 # remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
session_env
chmod +x ./myna-desktop
flatpak --version | tee out/version.txt
dpkg -l xdg-dbus-proxy 2>/dev/null | tail -1 | tee -a out/version.txt
GR=(--filesystem="$HOME/lab:ro" --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0)
try() { # NAME COMMAND...
    local name=$1; shift
    "$@" > "out/$name.log" 2>&1 &
    local pid=$! up=no
    for _ in $(seq 25); do
        busctl --user --no-pager list --acquired | grep -q $DAEMON && { up=yes; break; }
        sleep 1
    done
    log "$name: bus name acquired: $up; handshake errors: $(grep -c 'handshake failed' out/$name.log)"
    flatpak kill $APPID 2>/dev/null; kill $pid 2>/dev/null; sleep 3
}
try 1-plain flatpak run $APPID
try 2-command-shipped flatpak run --command=myna-desktop $APPID --spawn-providers /app/engines
try 3-command-tree flatpak run "${GR[@]}" --command="$HOME/lab/myna-desktop" $APPID "${SPAWN[@]}"
try 4-command-tree-vv flatpak run -vv "${GR[@]}" --command="$HOME/lab/myna-desktop" $APPID "${SPAWN[@]}"
try 5-tree-no-grants flatpak run --filesystem="$HOME/lab:ro" --command="$HOME/lab/myna-desktop" $APPID "${SPAWN[@]}"
log "session bus on host: $DBUS_SESSION_BUS_ADDRESS"
log "done"
