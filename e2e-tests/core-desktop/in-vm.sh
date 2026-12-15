#!/bin/bash
# The steps smoke.sh runs inside the Core Desktop VM, one per call.
set -euo pipefail
export XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus
# snap run moves XDG_RUNTIME_DIR into the snap's own dir: name the socket.
wayland=/run/user/1000/wayland-0
fields=$HOME/snap/myna-e2e-driver/common/fields.json
session=ubuntu-desktop-session

control_activation() {
    # This lane drives dictation through the control socket; the portal
    # path would open the desktop's shortcut dialog on first bind and take
    # focus from the UI under test. The portal itself is covered by the
    # hermetic myna-desktop test.
    mkdir -p "$HOME/.config/systemd/user/snap.myna.myna.service.d"
    printf "%s\n" "[Service]" "Environment=MYNA_ACTIVATION=control" \
        > "$HOME/.config/systemd/user/snap.myna.myna.service.d/activation.conf"
    systemctl --user daemon-reload
}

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
    control_activation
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
mic)
    # The classic suites' virtual microphone (e2e-tests/vm/provision.sh),
    # made at runtime: the snapped PipeWire reads no /etc/pipewire. A null
    # sink, and a loopback whose source has a real microphone's class and
    # becomes the default input; neither pauses when idle. The clip loops
    # on the sink until `mic-stop`, read from stdin: the pipewire snap has
    # a private /tmp.
    pipewire.pw-cli create-node adapter '{ factory.name = support.null-audio-sink
        node.name = myna-e2e-speaker media.class = Audio/Sink audio.position = [ FL FR ]
        node.pause-on-idle = false session.suspend-timeout-seconds = 0 object.linger = true }' >/dev/null
    systemd-run --user --collect --unit=myna-e2e-loopback pipewire.pw-loopback \
        --capture-props='node.name=myna-e2e-mic.input node.passive=true target.object=myna-e2e-speaker stream.capture.sink=true' \
        --playback-props='node.name=myna-e2e-mic media.class=Audio/Source audio.position=[FL FR] node.pause-on-idle=false'
    id=
    for _ in $(seq 20); do
        id=$(pipewire.pw-cli ls Node 2>/dev/null | awk '/^\tid /{id=$2} /node.name = "myna-e2e-mic"/{print id+0; exit}')
        [ -n "$id" ] && break
        sleep 0.5
    done
    [ -n "$id" ] || { echo "no myna-e2e-mic node"; pipewire.pw-cli ls Node | grep node.name; exit 1; }
    pipewire.wpctl set-default "$id"
    systemd-run --user --collect --unit=myna-e2e-clip \
        sh -c "while :; do pipewire.pw-cat --playback --target myna-e2e-speaker - <'$2' || sleep 1; done"
    pipewire.wpctl inspect @DEFAULT_AUDIO_SOURCE@ | grep 'node.name'
    ;;
mic-stop)
    systemctl --user stop myna-e2e-clip myna-e2e-loopback 2>/dev/null || true
    ;;
hears)
    # The daemon's capture level while it records: non-zero only if the
    # virtual microphone's audio arrives (as dictation_hears_audio).
    dbus=(com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation)
    snap run myna.toggle
    peak=0
    for _ in $(seq 20); do
        peak=$(busctl --user get-property "${dbus[@]}" AudioPeak | awk '{print $2}')
        awk -v p="$peak" 'BEGIN { exit !(p > 0.01) }' && break
        sleep 0.5
    done
    snap run myna.toggle
    echo "AudioPeak $peak"
    awk -v p="$peak" 'BEGIN { exit !(p > 0.01) }'
    ;;
parakeet)
    # The real backend in place of the fake: this tree's build sideloaded
    # (`parakeet SNAP COMP`) or the store's main build (`parakeet store`).
    if [ "$2" = store ]; then
        sudo snap install myna-parakeet --channel=latest/edge/main
        # Builds before the first-run work (myna#122) install it from a hook.
        snap components myna-parakeet | grep -q '^myna-parakeet+model-parakeet-int8 *installed' \
            || sudo snap install myna-parakeet+model-parakeet-int8
    else
        sudo snap install --dangerous "/tmp/$2"
        sudo snap install --dangerous "/tmp/$3"
        # A sideloaded snap gets no auto-connections.
        sudo snap connect myna-parakeet:hardware-observe
        sudo snap connect myna-parakeet:system-observe
    fi
    sudo snap disconnect myna:backend myna-fake-backend:provider 2>/dev/null || true
    sudo snap connect myna:backend myna-parakeet:provider
    control_activation
    systemctl --user restart snap.myna.myna.service
    for _ in $(seq 60); do
        [ -S /var/snap/myna-parakeet/common/share/provider/myna.sock ] \
            && journalctl --user -u snap.myna.myna.service -b --no-pager | tail -n 20 | grep -q 'daemon ready' && exit 0
        sleep 1
    done
    sudo journalctl -u snap.myna-parakeet.server -b --no-pager | tail -n 20
    exit 1
    ;;
transcribe)
    # The clip playing on the virtual microphone, dictated into a cleared
    # field: WORD must arrive. A cold model load takes 15-20 s on a CI guest.
    word=$2
    busctl --user call com.canonical.Myna.E2eField /com/canonical/Myna/E2eField \
        org.freedesktop.Application ActivateAction 'sava{sv}' clear 0 0
    busctl --user call com.canonical.Myna.E2eField /com/canonical/Myna/E2eField \
        org.freedesktop.Application ActivateAction 'sava{sv}' focus 1 s plain 0
    snap run myna.toggle
    sleep "${3:-12}"
    snap run myna.toggle
    for _ in $(seq 60); do
        grep -qi "$word" "$fields" && { cat "$fields"; exit 0; }
        sleep 1
    done
    cat "$fields"; journalctl --user -u snap.myna.myna.service -b --no-pager | tail -n 20
    exit 1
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
