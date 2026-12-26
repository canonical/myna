#!/bin/bash
# Lab probe (KDE, Xfce): the HUD binary in its own sandbox beside the daemon's.
# The app is one Flatpak on the GNOME runtime (GTK 4 and libadwaita), holding
# myna-desktop and myna-hud with the layer-shell library. The daemon runs with
# its Parakeet provider; the HUD runs as a second instance of the app
# (flatpak run --command=myna-hud), hosting itself on layer-shell (Plasma,
# --socket=wayland) or X11 (Xfce, --socket=x11), and consuming the daemon's
# bus name. A toggle with the virtual microphone playing puts the pill on
# screen: the screenshots show it.
# Push: flatpak-lib.sh myna-desktop myna-hud libgtk4-layer-shell.so.0
#       myna-parakeet.provider field-app.py portal-shot.sh uinput-keys.py
#       en-sentence.wav. Needs FP_BASE=1 FP_GNOME=49.
# shellcheck disable=SC2012,SC2016,SC2086 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
GRANTS=(--filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0)
session_env
field_up
mic_up en-sentence.wav
chmod +x ./myna-desktop ./myna-hud
prop() { gdbus call --session --dest $DAEMON --object-path $OBJ \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
toggle() { gdbus call --session --dest $DAEMON --object-path $OBJ --method $DAEMON.Toggle >/dev/null; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
state_is() { [ "$(prop State)" = "$1" ]; }

build_app "$APPID" myna-desktop myna-desktop myna-hud libgtk4-layer-shell.so.0 || { log "app build failed"; exit 1; }
log "flatpak $(flatpak --version), runtime $RUNTIME_ID//$RUNTIME, app $(du -sh ~/.local/share/flatpak/app/$APPID | cut -f1)"
if [ -n "${FP_PREBUILT:-}" ]; then
    # The app as `make flatpak` built it: its own finish-args, and the daemon
    # started the way a shortcut press starts it, by D-Bus activation. (A second
    # `flatpak run` of it would lose the name to the activated instance.)
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.StartServiceByName $DAEMON 0 > out/activation.txt 2>&1
    log "daemon activated over D-Bus: $(tr '\n' ' ' < out/activation.txt)"
else
    flatpak run "${GRANTS[@]}" "$APPID" "${SPAWN[@]}" > out/app.log 2>&1 &
    log "daemon sandbox (flatpak run pid $!)"
fi
waiting 120 state_is idle; log "daemon state=$(prop State)"

case $LAB_DESKTOP in
    kde) HOST=(--host layer-shell); SOCK=(--socket=wayland --device=dri) ;;
    *) HOST=(--host x11); SOCK=(--socket=x11 --share=ipc --device=dri) ;;
esac
flatpak run "${SOCK[@]}" --command=myna-hud "$APPID" "${HOST[@]}" > out/hud.log 2>&1 &
HUD=$!
log "HUD sandbox (flatpak run pid $HUD): ${SOCK[*]} ${HOST[*]}"
sleep 6
log "HUD sandbox alive: $(kill -0 $HUD 2>/dev/null && echo yes || echo NO); flatpak ps: $(flatpak ps --columns=application,pid | tr '\t' ' ' | tr '\n' ';')"
snapshot 1-idle
clear_field
toggle; waiting 60 state_is recording; log "toggle -> state=$(prop State)"
sleep 6
snapshot 2-recording
log "HUD registered with the daemon: $(grep -c RegisterClient out/app.log) RegisterClient line(s)"
toggle; waiting 60 state_is idle; log "stop -> state=$(prop State)"
sleep 2
log "FIELD: '$(typed)'"
snapshot 3-after
tail -n 15 out/hud.log > out/hud-tail.log
journalctl --user --no-pager -o cat > out/journal.txt 2>&1
flatpak kill "$APPID" 2>/dev/null
mic_down
log "done"
