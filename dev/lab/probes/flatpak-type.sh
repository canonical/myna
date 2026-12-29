#!/bin/bash
# Lab probe (GNOME, KDE, Xfce): the tree's daemon in the installed app's
# sandbox types one dictated sentence, exactly once, into a focused field of
# the host through IBus with the app's grants.
# Push: flatpak-lib.sh myna-desktop field-app.py portal-shot.sh en-sentence.wav.
#       Run with BINS="bin=myna-desktop:myna-desktop" FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086,SC2329 # remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
session_env
field_up
chmod +x ./myna-desktop
prop() { gdbus call --session --dest $DAEMON --object-path $OBJ \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
# shellcheck disable=SC2317,SC2329 # run by `waiting`
state_is() { [ "$(prop State)" = "$1" ]; }
toggle() { gdbus call --session --dest $DAEMON --object-path $OBJ --method $DAEMON.Toggle > /dev/null; }
FAILED=0
fail() { FAILED=1; log "FAIL: $*"; }
GRANTS=(--filesystem="$HOME/lab:ro" --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0)
# The shipped launch: every engine under /app/engines, and the daemon takes
# the first by name (32fde1653). Record what is installed.
{ echo "engines:"; flatpak run --command=ls "$APPID" /app/engines; } > out/engines.txt 2>&1
log "spawning: ${SPAWN[*]}"
flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-desktop" "$APPID" "${SPAWN[@]}" > out/app.log 2>&1 &
waiting 120 sh -c "busctl --user --no-pager list --acquired | grep -q $DAEMON"
waiting 120 state_is idle
mic_default || exit 1
clear_field
toggle; waiting 30 state_is recording || fail "no recording: $(prop State)"
sleep 1
clip_once en-sentence.wav
toggle; waiting 30 state_is idle || fail "no idle: $(prop State)"
sleep 2
log "FIELD AFTER DICTATION: '$(typed)'"
said=$(typed | tr '[:upper:]' '[:lower:]' | tr -d '[:punct:]' | tr -s ' ' | sed 's/^ //; s/ $//')
[ "$said" = "the quick brown fox jumps over the lazy dog" ] || fail "the field holds '$(typed)', not the clip's sentence once"
snapshot 1-dictated
flatpak kill "$APPID" 2>/dev/null
log "done$([ "$FAILED" = 0 ] || echo ", with failures")"
exit "$FAILED"
