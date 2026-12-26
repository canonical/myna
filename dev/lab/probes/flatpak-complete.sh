#!/bin/bash
# Lab probe (GNOME, KDE, Xfce): the app as `make flatpak` built it and as a
# user installs it, with its two extensions (the Parakeet engine and its
# model), on the image flatpak-vm.sh install made (FP_PREBUILT=1).
#   1. The daemon is D-Bus activated and starts the engine the extension
#      carries: nothing is pushed into the app's data directory.
#   2. A second instance of the app (the CLI) finds that provider through the
#      app's runtime directory; Settings' own view of it is the screenshot.
#   3. On Plasma and Xfce the daemon's own supervisor hosts the HUD; on GNOME
#      it does not (the Shell extension's job).
#   4. A toggle with the virtual microphone playing types into the field.
#   5. Settings, in the app, shows the engine and its model.
# Push: flatpak-lib.sh field-app.py portal-shot.sh uinput-keys.py en-sentence.wav
#       shot-driver.py steps.txt. Run with BINS=none FP_PREBUILT=1 FP_GNOME=50.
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
prop() { gdbus call --session --dest $DAEMON --object-path $OBJ \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
toggle() { gdbus call --session --dest $DAEMON --object-path $OBJ --method $DAEMON.Toggle >/dev/null; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
state_is() { [ "$(prop State)" = "$1" ]; }

flatpak --user list --columns=ref,origin,size > out/flatpak-list.txt 2>&1
log "installed: $(awk '{print $1}' out/flatpak-list.txt | grep -i myna | tr '\n' ' ')"
log "the app's data dir before: $(ls ~/.var/app/$APPID/data 2>&1 | tr '\n' ' ')"
gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.StartServiceByName $DAEMON 0 > out/activation.txt 2>&1
log "daemon activated over D-Bus: $(tr '\n' ' ' < out/activation.txt)"
waiting 180 state_is idle; log "daemon state=$(prop State)"
flatpak ps --columns=application,pid,instance > out/flatpak-ps.txt 2>&1
log "providers published: $(ls "$XDG_RUNTIME_DIR/app/$APPID/providers" 2>&1 | tr '\n' ' ')"
log "the engine's files are the extension's: $(flatpak run --command=sh $APPID -c 'ls /app/engines /app/models; echo MODELS=$(ls /app/models/parakeet-int8 | tr "\n" " ")' 2>&1 | tr '\n' ' ')"
flatpak run --command=myna $APPID models > out/myna-models.txt 2>&1
log "the CLI (a second sandbox) lists: $(tr '\n' ' ' < out/myna-models.txt | cut -c1-300)"

log "hud-host processes: $(pgrep -af 'myna-hud-host|bin/myna-hud' | grep -v pgrep | awk '{print $1, $2}' | tr '\n' ';')"
snapshot 1-idle
clear_field
toggle; waiting 60 state_is recording; log "toggle -> state=$(prop State)"
sleep 7
snapshot 2-recording
log "hud while recording: $(pgrep -af 'bin/myna-hud( |$)' | grep -v 'hud-host' | awk '{print $1}' | tr '\n' ' ')"
toggle; waiting 60 state_is idle; log "stop -> state=$(prop State)"
sleep 2
log "FIELD AFTER DICTATION: '$(typed)'"
snapshot 3-dictated

# Settings in the app: the same sandbox, a second instance.
flatpak run --command=myna-config $APPID > out/settings.log 2>&1 &
SETTINGS=$!
sleep 12
log "Settings alive: $(kill -0 $SETTINGS 2>/dev/null && echo yes || echo NO); $(head -c 300 out/settings.log | tr '\n' ' ')"
snapshot 4-settings
# Settings' own widgets through AT-SPI (e2e-tests/tools/shot-driver.py), the
# steps from SETTINGS_STEPS in the pushed steps.txt, `dump` by default.
if [ -f shot-driver.py ]; then
    mapfile -t STEPS < <(cat steps.txt 2>/dev/null || echo dump)
    OUT_DIR=$PWD/out timeout 120 python3 shot-driver.py "${STEPS[@]}" > out/settings-driver.txt 2>&1
    log "Settings driver exit $?: $(tail -n 3 out/settings-driver.txt | tr '\n' ' ' | cut -c1-300)"
    snapshot 5-settings-after
fi
journalctl --user --no-pager -o cat > out/journal.txt 2>&1
flatpak kill "$APPID" 2>/dev/null
mic_down
log "done"
