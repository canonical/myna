#!/bin/bash
# The steps smoke.sh runs inside the Core Desktop VM, one per call.
set -euo pipefail
export XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus
# snap run moves XDG_RUNTIME_DIR into the snap's own dir: name the socket.
wayland=/run/user/1000/wayland-0
fields=$HOME/snap/myna-e2e-driver/common/fields.json
session=ubuntu-desktop-session

case $1 in
install)
    sudo snap install --dangerous "/tmp/$2"
    sudo snap install --dangerous "/tmp/$3"
    sudo snap install --dangerous --devmode "/tmp/$4"
    ;;
connections)
    # What the image will gadget-connect once ubuntu-core-desktop#105
    # (plus its three missing edges) lands, with the fake backend in
    # place of myna-parakeet.
    for c in "myna:backend myna-fake-backend:provider" \
             "myna:pipewire pipewire:pipewire" \
             "myna:desktop $session:desktop" \
             "myna:wayland $session:wayland" \
             "$session:dbus-myna-dictation-client myna:dictation" \
             "$session:dbus-myna-hud-client myna:hud"; do
        # shellcheck disable=SC2086 # two words: plug and slot
        sudo snap connect $c
    done
    snap connections myna
    ;;
daemon)
    # Harness workaround for the pinned image, not for Myna: desktop/26
    # points PIPEWIRE_RUNTIME_DIR at /run/user/1000 while its pipewire
    # snap listens in snap.pipewire/ (core-lab task
    # ucd-pipewire-runtime-dir-regression). Drop with the next pin bump
    # that ships the host-runtime pipewire.
    [ -e /run/user/1000/pipewire-0 ] || ln -s snap.pipewire/pipewire-0 /run/user/1000/pipewire-0
    systemctl --user restart snap.myna.myna.service
    for _ in $(seq 30); do
        journalctl --user -u snap.myna.myna.service -b --no-pager | grep -q 'daemon ready' && exit 0
        sleep 1
    done
    journalctl --user -u snap.myna.myna.service -b --no-pager | tail -n 20
    exit 1
    ;;
field)
    rm -f "$fields"
    systemd-run --user --collect --unit=myna-e2e-field \
        --setenv=WAYLAND_DISPLAY="$wayland" snap run myna-e2e-driver.field
    for _ in $(seq 60); do
        # No python on a Core Desktop host: match field-app's JSON as text.
        grep -q '"focus": "plain"' "$fields" 2>/dev/null && grep -q '"active": true' "$fields" && { cat "$fields"; exit 0; }
        sleep 1
    done
    cat "$fields" 2>/dev/null; journalctl --user -u myna-e2e-field --no-pager | tail -n 20
    exit 1
    ;;
dictate)
    snap run myna.toggle; sleep 4; snap run myna.toggle
    for _ in $(seq 30); do
        grep -q 'quick brown fox' "$fields" && { cat "$fields"; exit 0; }
        sleep 1
    done
    cat "$fields"; journalctl --user -u snap.myna.myna.service -b --no-pager | tail -n 20
    exit 1
    ;;
hud)
    # The shell extension starts the renderer through snapd's privileged
    # launcher; snapd runs it in a transient scope of its own.
    systemctl --user list-units --no-legend 'snap.myna.hud-*.scope' | grep -q running
    ;;
denials)
    since=$2 allow=$3
    sudo journalctl --since "@$since" --no-pager | grep 'apparmor="DENIED"' \
        | grep -E 'label="snap\.myna\.|peer_label="snap\.myna\.' \
        | grep -v 'snap.myna-e2e-driver' >/tmp/denials || true
    grep -v -E -f <(grep -v '^#' "$allow" | grep .) /tmp/denials >/tmp/denials.new || true
    echo "$(wc -l </tmp/denials) denials, $(wc -l </tmp/denials.new) not allowlisted"
    cat /tmp/denials.new
    [ ! -s /tmp/denials.new ]
    ;;
esac
