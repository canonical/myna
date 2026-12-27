#!/bin/bash
# The steps smoke.sh runs inside the Core Desktop VM, one per call.
set -euo pipefail
export XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus
# snap run moves XDG_RUNTIME_DIR into the snap's own dir: name the socket.
wayland=/run/user/1000/wayland-0
fields=$HOME/snap/myna-e2e-driver/common/fields.json
session=ubuntu-desktop-session

disabled_extensions() {
    snap run --shell "$session.gnome-shell" \
        -c "exec gsettings $1 org.gnome.shell disabled-extensions \"\$@\"" bash "${@:2}"
}

hud_unregistered() {
    journalctl --user -u snap.myna.myna.service -I --no-pager -o cat |
        awk '/dbus: (RegisterClient|UnregisterClient|pruned vanished client) / { last = $0 }
             END { exit !(last ~ / -> 0 client\(s\)$/) }'
}

notification_accepted() {
    # A reply belongs to the call with the same caller and serial.
    awk '
        /^method call / { calls[substr($4, 8), substr($7, 8)] = 1; reply = 0 }
        /^method return / { reply = ((substr($6, 13), substr($8, 14)) in calls) }
        /^(signal|error) / { reply = 0 }
        reply && /^[[:space:]]+uint32 [1-9][0-9]*$/ { accepted = 1; exit }
        END { exit !accepted }
    ' "$1"
}

cleanup_notification() {
    if [ -n "${monitor:-}" ]; then
        kill "$monitor" 2>/dev/null || true
        wait "$monitor" 2>/dev/null || true
    fi
    cat "$log"
    rm -f "$log"
    disabled_extensions set "$previously_disabled"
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
             "myna:notifications $session:dbus-freedesktop-notifications" \
             "myna:wayland $session:wayland" \
             "$session:dbus-myna-dictation-client myna:dictation" \
             "$session:dbus-myna-hud-client myna:hud"; do
        # shellcheck disable=SC2086 # two words: plug and slot
        sudo snap connect $c
    done
    snap connections myna
    ;;
daemon)
    systemctl --user restart snap.myna.myna.service
    for _ in $(seq 30); do
        # Not grep -q: it quits at the match, and pipefail then reports
        # journalctl's SIGPIPE as a failure once the journal is long enough.
        journalctl --user -u snap.myna.myna.service -b --no-pager | grep 'daemon ready' >/dev/null && exit 0
        sleep 1
    done
    journalctl --user -u snap.myna.myna.service -b --no-pager | tail -n 20
    exit 1
    ;;
portal)
    case ${2:-} in
    request)
        # Settings' explicit setup action asks for the portal bind without
        # poking the dictation trigger. Wait for BindShortcuts, then leave
        # the dialog up for the host to accept it like a user would.
        log=$(mktemp)
        dbus-monitor --session "interface='org.gnome.Settings.GlobalShortcutsProvider'" \
            >"$log" 2>&1 &
        mon=$!
        busctl --user call com.canonical.Myna.Dictation \
            /com/canonical/Myna/Dictation com.canonical.Myna.Dictation RequestShortcut
        ok=0
        for _ in $(seq 30); do
            if grep -q 'member=BindShortcuts' "$log"; then ok=1; break; fi
            sleep 0.5
        done
        [ "$ok" = 0 ] || sleep 1
        kill "$mon" 2>/dev/null || true
        wait "$mon" 2>/dev/null || true
        cat "$log"
        rm -f "$log"
        [ "$ok" = 1 ]
        ;;
    bound)
        # The host accepted the dialog; wait for the daemon to persist the
        # confirmed marker, publish the portal activation and say the
        # shortcut is bound, with the field having its focus back.
        marker=$HOME/snap/myna/common/.config/myna-desktop/portal-shortcut
        act=
        setup=
        for _ in $(seq 30); do
            act=$(busctl --user get-property com.canonical.Myna.Dictation \
                /com/canonical/Myna/Dictation com.canonical.Myna.Dictation \
                Activation 2>/dev/null || true)
            setup=$(busctl --user get-property com.canonical.Myna.Dictation \
                /com/canonical/Myna/Dictation com.canonical.Myna.Dictation \
                Setup 2>/dev/null || true)
            if [ -f "$marker" ] \
                && [ "$act" = 's "portal"' ] \
                && echo "$setup" | grep -q '"bound' \
                && grep -q '"focus": "plain"' "$fields" \
                && grep -q '"active": true' "$fields"; then
                echo "$act"; echo "$setup"; cat "$marker"; exit 0
            fi
            sleep 1
        done
        echo "activation: $act"
        echo "setup: $setup"
        cat "$fields" 2>/dev/null || true
        ls -la "$marker" 2>&1 || true
        exit 1
        ;;
    *)
        echo "usage: in-vm.sh portal request|bound" >&2
        exit 2
        ;;
    esac
    ;;
field)
    rm -f "$fields"
    # A field app started while the Shell is not yet serving clients dies
    # with "Gtk couldn't be initialized" (24 s into a run, 2026-12-26) and
    # never writes its state: start it again when it exits without one. The
    # log says which attempt got it, so the rate stays visible.
    for attempt in 1 2 3; do
        for _ in $(seq 60); do [ -S "$wayland" ] && break; sleep 1; done
        began=$(date +%s)
        systemd-run --user --collect --unit=myna-e2e-field \
            --setenv=WAYLAND_DISPLAY="$wayland" snap run myna-e2e-driver.field
        for tick in $(seq 30); do
            # No python on a Core Desktop host: match field-app's JSON as text.
            if grep -q '"focus": "plain"' "$fields" 2>/dev/null && grep -q '"active": true' "$fields"; then
                echo "field: up on attempt $attempt"
                cat "$fields"
                exit 0
            fi
            # Gone with no state: it crashed, do not wait the rest of the 30 s.
            [ "$tick" -gt 4 ] && ! systemctl --user is-active --quiet myna-e2e-field && break
            sleep 1
        done
        echo "field: no state (attempt $attempt)"
        journalctl --user --since "@$began" --no-pager -o cat 2>&1 | grep -v 'apparmor=' | tail -n 25 || true
        systemctl --user stop myna-e2e-field 2>/dev/null || true
    done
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
    systemctl --user list-units --no-legend 'snap.myna.hud-*.scope' | grep running
    ;;
notification)
    systemctl --user stop myna-e2e-field
    previously_disabled=$(disabled_extensions get)
    case "$previously_disabled" in
        '@as []'|'[]') disabled="['myna-shell@canonical.com']" ;;
        '['*']') disabled="${previously_disabled%]}, 'myna-shell@canonical.com']" ;;
        *) echo "Unexpected disabled-extensions value: $previously_disabled" >&2; exit 1 ;;
    esac
    log=$(mktemp)
    trap 'cleanup_notification' EXIT
    # A registered HUD suppresses the notification fallback.
    disabled_extensions set "$disabled"
    dbus-monitor --session \
        "type='method_call',destination='org.freedesktop.Notifications',interface='org.freedesktop.Notifications',member='Notify',arg0='Myna',arg4='No text field focused'" \
        "type='method_return',sender='org.freedesktop.Notifications'" >"$log" 2>&1 &
    monitor=$!
    dictation=(com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation)
    for _ in $(seq 30); do
        if grep -q 'member=NameAcquired' "$log" && hud_unregistered &&
            [ "$(busctl --user get-property "${dictation[@]}" State)" = 's "idle"' ]; then
            snap run myna.toggle
            for _ in $(seq 30); do
                notification_accepted "$log" && exit 0
                sleep 0.5
            done
            echo 'No successful Notify reply for "No text field focused"' >&2
            exit 1
        fi
        sleep 1
    done
    echo 'D-Bus monitor, HUD teardown or idle dictation not ready' >&2
    exit 1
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
    # The dictation before this check may still be finalizing: a press then
    # is dropped, and the check would toggle a session on at its end.
    for _ in $(seq 40); do
        [ "$(busctl --user get-property "${dbus[@]}" State)" = 's "idle"' ] && break
        sleep 0.5
    done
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
    systemctl --user restart snap.myna.myna.service
    for _ in $(seq 60); do
        [ -S /var/snap/myna-parakeet/common/share/provider/myna.sock ] \
            && journalctl --user -u snap.myna.myna.service -b --no-pager | tail -n 20 | grep 'daemon ready' >/dev/null && exit 0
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
