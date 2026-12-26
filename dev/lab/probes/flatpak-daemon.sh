#!/bin/bash
# Lab probe (GNOME, Xfce): dictation end to end through the daemon in a
# Flatpak. The app holds myna-desktop and the Parakeet int8 provider (a CPU
# engine, a managed Python 3.13 and its venv under /app, the model in the
# app's data directory: flatpak-vm.sh base). It runs with the three grants the
# earlier probes found, the virtual microphone plays a speech clip, and a
# toggle through the daemon's D-Bus name (owned from the sandbox: it is under
# the app id) records, transcribes and commits into the focused field.
# Push: flatpak-lib.sh myna-desktop myna-parakeet.provider field-app.py
#       portal-shot.sh uinput-keys.py en-sentence.wav. Needs FP_BASE=1.
# shellcheck disable=SC2012,SC2016,SC2086 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
session_env
field_up
mic_up en-sentence.wav
chmod +x ./myna-desktop
prop() { gdbus call --session --dest $DAEMON --object-path /com/canonical/Myna/Dictation \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
toggle() { gdbus call --session --dest $DAEMON --object-path /com/canonical/Myna/Dictation --method $DAEMON.Toggle >/dev/null; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
state_is() { [ "$(prop State)" = "$1" ]; }

FP_BASE=1 build_app "$APPID" myna-desktop myna-desktop || { log "app build failed"; exit 1; }
log "flatpak $(flatpak --version), runtime $RUNTIME, app $(du -sh ~/.local/share/flatpak/app/$APPID | cut -f1)"

flatpak run --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0 --filesystem=xdg-run/myna:create "$APPID" "${SPAWN[@]}" \
    > out/app.log 2>&1 &
APP=$!
log "flatpak run (pid $APP); host pids of its processes: $(pgrep -f 'bwrap' | wc -l) bwrap"
waiting 120 state_is idle; log "daemon state=$(prop State) after startup"
flatpak ps --columns=application,pid,instance > out/flatpak-ps.txt 2>&1
ls -la "$XDG_RUNTIME_DIR/myna/" > out/host-run-myna.txt 2>&1
log "host $XDG_RUNTIME_DIR/myna/ holds: $(ls "$XDG_RUNTIME_DIR/myna/" | tr '\n' ' ') ($(stat -c %F "$XDG_RUNTIME_DIR/myna/fcitx5.sock" 2>&1))"
snapshot 1-daemon-up

clear_field
toggle; waiting 60 state_is recording; log "toggle -> state=$(prop State)"
waiting 15 sh -c "awk -v p=\"\$(gdbus call --session --dest $DAEMON --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get $DAEMON AudioPeak | tr -dc '0-9.')\" 'BEGIN{exit !(p > 0.01)}'"
log "audio peak reaches the daemon: rc=$?"
sleep 8
log "while recording the field holds: '$(typed)'"
toggle
waiting 60 state_is idle; log "stop -> state=$(prop State)"
sleep 2
log "FIELD AFTER DICTATION: '$(typed)'"
snapshot 2-dictated
flatpak ps --columns=application,pid > out/flatpak-ps-2.txt 2>&1
kill "$APP" 2>/dev/null
flatpak kill "$APPID" 2>/dev/null
mic_down
log "done"
