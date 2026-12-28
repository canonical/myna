#!/bin/bash
# Lab probe (GNOME with a GlobalShortcuts backend: resolute): Settings in the
# Flatpak sets up the dictation key through the portal. The tree's daemon and
# Settings run inside the installed app's sandbox (the app's runtime and
# files, these two binaries), the desktop's "Add Keyboard Shortcuts" dialog is
# accepted with Alt+A on the virtual keyboard, and Settings then shows the key.
# Push: flatpak-lib.sh myna-desktop myna-config field-app.py portal-shot.sh
#       uinput-keys.py en-sentence.wav shot-driver.py steps.txt.
#       Run with BINS="bin=myna-desktop:myna-desktop bin=myna-config:myna-config"
#       FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2086,SC2329 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
session_env
field_up
chmod +x ./myna-desktop ./myna-config
prop() { gdbus call --session --dest $DAEMON --object-path $OBJ \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
state_is() { [ "$(prop State)" = "$1" ]; }
setup_has() { prop Setup | grep -q "$1"; }
key() { timeout 5 sh -c "echo $1 > keys.fifo"; }
FAILED=0
fail() { FAILED=1; log "FAIL: $*"; }
GRANTS=(--filesystem="$HOME/lab:ro" --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0)

flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-desktop" "$APPID" "${SPAWN[@]}" > out/app.log 2>&1 &
# gdbus would D-Bus activate the installed app's own daemon if ours is not up yet.
waiting 120 sh -c "busctl --user --no-pager list --acquired | grep -q $DAEMON"
waiting 120 state_is idle; log "daemon state=$(prop State), setup=$(prop Setup)"
waiting 10 setup_has unbound || fail "Setup is not unbound before the request: $(prop Setup)"

flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-config" "$APPID" > out/settings.log 2>&1 &
SETTINGS=$!
sleep 12
kill -0 $SETTINGS 2>/dev/null || fail "Settings is not running"
snapshot 1-settings
mapfile -t BEFORE < <(cat steps-before.txt 2>/dev/null || echo dump)
OUT_DIR=$PWD/out APP_PID=$SETTINGS timeout 120 python3 shot-driver.py "${BEFORE[@]}" > out/settings-before.txt 2>&1
log "before: $(tail -n 4 out/settings-before.txt | tr '\n' ' ' | cut -c1-400)"
grep -q "cannot set up the shortcut" out/settings-before.txt && fail "Settings still says the desktop cannot set up the shortcut"
snapshot 2-before
OUT_DIR=$PWD/out APP_PID=$SETTINGS timeout 60 python3 shot-driver.py activate:Set\ up > out/settings-press.txt 2>&1
log "pressed Set up: exit $?"
sleep 4
snapshot 3-dialog
key alt+a
waiting 60 setup_has bound; log "after the dialog: setup=$(gdbus call --session --dest $DAEMON --object-path $OBJ --method org.freedesktop.DBus.Properties.Get $DAEMON Setup)"
setup_has bound || fail "the key is not bound: $(prop Setup)"
sleep 3
snapshot 4-bound
mapfile -t AFTER < <(cat steps-after.txt 2>/dev/null || echo dump)
OUT_DIR=$PWD/out APP_PID=$SETTINGS timeout 120 python3 shot-driver.py "${AFTER[@]}" > out/settings-after.txt 2>&1
grep -q "'Set up'" out/settings-after.txt && fail "Settings still offers Set up once the key is bound"
grep -q "cannot set up the shortcut" out/settings-after.txt && fail "Settings says the desktop cannot set up the shortcut"
log "after: $(tail -n 4 out/settings-after.txt | tr '\n' ' ' | cut -c1-400)"
journalctl --user --no-pager -o cat > out/journal.txt 2>&1
flatpak kill "$APPID" 2>/dev/null
log "done$([ "$FAILED" = 0 ] || echo ", with failures")"
exit "$FAILED"
