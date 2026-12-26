#!/bin/bash
# Lab probe (GNOME with a GlobalShortcuts backend: resolute): a key press
# reaches the daemon in the Flatpak through the GlobalShortcuts portal. The
# sandbox asks the portal to bind the dictation trigger (RequestShortcut, the
# call Settings makes); the desktop's "Add Keyboard Shortcuts" dialog is
# accepted with Alt+A on the virtual keyboard, as a person would; then a real
# Super+T on that keyboard toggles dictation into the focused field.
# Push: flatpak-lib.sh myna-desktop myna-parakeet.provider field-app.py
#       portal-shot.sh uinput-keys.py en-sentence.wav. Needs FP_BASE=1.
# shellcheck disable=SC2012,SC2016,SC2086 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
session_env
field_up
mic_up en-sentence.wav
chmod +x ./myna-desktop
call() { gdbus call --session --dest $DAEMON --object-path $OBJ --method "$@"; }
prop() { gdbus call --session --dest $DAEMON --object-path $OBJ \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
state_is() { [ "$(prop State)" = "$1" ]; }
key() { timeout 5 sh -c "echo $1 > keys.fifo"; }

FP_BASE=1 build_app "$APPID" myna-desktop myna-desktop || { log "app build failed"; exit 1; }
log "flatpak $(flatpak --version), $(gnome-shell --version 2>/dev/null), portal $(dpkg -s xdg-desktop-portal | grep ^Version)"
flatpak run --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0 "$APPID" "${SPAWN[@]}" > out/app.log 2>&1 &
log "flatpak run (pid $!)"
waiting 120 state_is idle; log "daemon state=$(prop State), activation=$(prop Activation), setup=$(prop Setup)"
gdbus introspect --session --dest org.freedesktop.portal.Desktop --object-path /org/freedesktop/portal/desktop > out/portal-introspect.txt 2>&1
log "GlobalShortcuts on the portal: $(grep -c 'org.freedesktop.portal.GlobalShortcuts' out/portal-introspect.txt)"

call $DAEMON.RequestShortcut > out/request.txt 2>&1
sleep 4
snapshot 1-bind-dialog
key alt+a
waiting 30 sh -c "[ \"\$(gdbus call --session --dest $DAEMON --object-path $OBJ --method org.freedesktop.DBus.Properties.Get $DAEMON Activation)\" = \"(<'portal'>,)\" ]"
log "after the dialog: activation=$(prop Activation), setup=$(prop Setup)"
snapshot 2-bound
clear_field
key super+t
waiting 60 state_is recording; log "Super+T -> state=$(prop State)"
sleep 8
key super+t
waiting 60 state_is idle; log "Super+T again -> state=$(prop State)"
sleep 2
log "FIELD AFTER THE KEY PRESSES: '$(typed)'"
snapshot 3-dictated
find ~/.var/app/$APPID -name 'portal-shortcut*' > out/marker.txt 2>&1
flatpak kill "$APPID" 2>/dev/null
mic_down
log "done"
