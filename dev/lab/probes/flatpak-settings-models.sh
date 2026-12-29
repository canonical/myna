#!/bin/bash
# Lab probe (GNOME resolute): what Settings shows and offers for the engines
# and models in a Flatpak that has two engine extensions installed. The tree's
# daemon (starting every engine under /app/engines, as the app does) and the
# tree's Settings run inside the installed app's sandbox; the pages are dumped
# and photographed. Read the dumps: the probe only fails when Settings or its
# driver does not run.
# Push: flatpak-lib.sh myna-desktop myna-config field-app.py portal-shot.sh
#       shot-driver.py uinput-keys.py steps.txt.
#       Run with BINS="bin=myna-desktop:myna-desktop bin=myna-config:myna-config"
#       FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086,SC2317,SC2329 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
session_env
chmod +x ./myna-desktop ./myna-config
prop() { gdbus call --session --dest $DAEMON --object-path $OBJ \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
state_is() { [ "$(prop State)" = "$1" ]; }
FAILED=0
fail() { FAILED=1; log "FAIL: $*"; }
GRANTS=(--filesystem="$HOME/lab:ro" --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0)

flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-desktop" "$APPID" "${SPAWN[@]}" > out/app.log 2>&1 &
waiting 120 sh -c "busctl --user --no-pager list --acquired | grep -q $DAEMON"
waiting 120 state_is idle; log "daemon state=$(prop State)"
sleep 8
log "TextModels=$(prop TextModels) ModelEngines=$(prop ModelEngines | cut -c1-300)"
ls /run/user/1000/app/$APPID/providers 2>&1 | tr '\n' ' ' > out/providers.txt; log "providers: $(cat out/providers.txt)"

flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-config" "$APPID" > out/settings.log 2>&1 &
SETTINGS=$!
sleep 12
kill -0 $SETTINGS 2>/dev/null || fail "Settings is not running"
snapshot 1-settings
if [ ! -p keys.fifo ]; then
    mkfifo keys.fifo
    sudo setsid python3 uinput-keys.py keys.fifo > out/uinput.log 2>&1 < /dev/null &
    for _ in $(seq 100); do grep -qx ready out/uinput.log 2>/dev/null && break; sleep 0.1; done
fi
key() { timeout 5 sh -c "echo $1 > keys.fifo"; }
# open_row NAME: Tab along Settings until the row has the focus, then Enter
# (a list row offers no AT-SPI action to press).
open_row() {
    local i
    for i in $(seq 80); do
        if OUT_DIR=$PWD/out APP_PID=$SETTINGS timeout 20 python3 shot-driver.py whofocus 2>&1 | grep -q "$1"; then
            key enter; log "opened '$1' after $i tabs"; return 0
        fi
        key tab; sleep 0.3
    done
    fail "no focus on '$1' after 80 tabs"; return 1
}
# steps.txt: batches of driver steps separated by a line of "---"; Settings is
# photographed after each batch; `dictate` speaks one sentence, `keys:A B` presses keys, `open:ROW` Tabs to a list row and presses it (the driver's own shot needs X11).
# dictate: one sentence through the daemon; app.log says which backend served it.
dictate() {
    mic_default || { fail "no virtual mic"; return 1; }
    field_up; clear_field
    : > out/dictation-mark; before=$(grep -c "connected to" out/app.log)
    gdbus call --session --dest $DAEMON --object-path $OBJ --method $DAEMON.Toggle > /dev/null
    waiting 30 state_is recording || fail "no recording: $(prop State)"
    sleep 1; clip_once en-sentence.wav
    gdbus call --session --dest $DAEMON --object-path $OBJ --method $DAEMON.Toggle > /dev/null
    waiting 30 state_is idle || fail "no idle: $(prop State)"
    sleep 2
    log "backend connections during the dictation: $(grep "connected to" out/app.log | tail -n +$((before + 1)) | tr '\n' ' ')"
    log "FIELD AFTER DICTATION: '$(typed)'"
    log "all connections: $(grep "connected to" out/app.log | tr '\n' ' ')"
}
n=0; batch=()
run_batch() {
    [ "${#batch[@]}" -gt 0 ] || return 0
    n=$((n + 1))
    OUT_DIR=$PWD/out APP_PID=$SETTINGS timeout 150 python3 shot-driver.py "${batch[@]}" > "out/batch-$n.txt" 2>&1
    rc=$?
    log "batch $n (${batch[*]}): exit $rc"
    [ "$rc" = 0 ] || fail "batch $n exited $rc"
    snapshot "batch-$n"
    batch=()
}
while IFS= read -r line; do
    case $line in
        ---) run_batch ;;
        dictate) run_batch; dictate ;;
        keys:*) run_batch; for k in ${line#keys:}; do key "$k"; sleep 0.5; done; sleep 2 ;;
        open:*) run_batch; open_row "${line#open:}"; sleep 3 ;;
        *) batch+=("$line") ;;
    esac
done < <(cat steps.txt 2>/dev/null || echo dump)
run_batch
journalctl --user --no-pager -o cat > out/journal.txt 2>&1
flatpak kill "$APPID" 2>/dev/null
log "done$([ "$FAILED" = 0 ] || echo ", with failures")"
exit "$FAILED"
