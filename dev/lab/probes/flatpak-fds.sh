#!/bin/bash
# Lab probe (GNOME, KDE, Xfce): which descriptors the daemon holds while it
# dictates and after, and whether any outlive the dictation. One dictation per
# cycle (the virtual microphone plays the sentence); each cycle lists the
# daemon's, PipeWire's and ibus-daemon's descriptors by type and target while
# recording and 1 s, 3 s and 8 s after the stop. The probe fails when the idle
# count 8 s after a stop is above the count before the first dictation.
# Push: flatpak-lib.sh field-app.py uinput-keys.py en-sentence.wav; optionally
#       cycles (a number, default 20). Run with BINS=none FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2086,SC2231,SC2329 # remote quoting, word lists, predicates run by `waiting`
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
session_env
field_up
mic_default || exit 1
prop() { gdbus call --session --dest $DAEMON --object-path $OBJ \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
toggle() { gdbus call --session --dest $DAEMON --object-path $OBJ --method $DAEMON.Toggle >/dev/null; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
state_is() { [ "$(prop State)" = "$1" ]; }
FAILED=0
fail() { FAILED=1; log "FAIL: $*"; }

gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.StartServiceByName $DAEMON 0 > out/activation.txt 2>&1
waiting 180 state_is idle; state_is idle || fail "the daemon did not come up idle"
published() { [ -S "$XDG_RUNTIME_DIR/app/$APPID/providers/$1/speech.sock" ]; }
waiting 60 published myna-parakeet || fail "no Parakeet socket"
sleep 5

# fd_dump LABEL PID: one line of counts and the sorted targets, with the
# numbers and ids that differ per descriptor collapsed so that a leak shows as a count.
fd_dump() {
    local label=$1 pid=$2 name=$3
    [ -n "$pid" ] && [ -d /proc/$pid/fd ] || { echo "$label $name gone"; return; }
    for f in /proc/$pid/fd/*; do readlink "$f" 2>/dev/null; done \
        | sed -E 's/[0-9]+/N/g; s/^(anon_inode:[^ ]*).*/\1/' | sort | uniq -c | sort -rn > "out/fds-$label-$name.txt"
    echo "$label $name total=$(ls /proc/$pid/fd | wc -l) rss_kb=$(awk '/VmRSS/ {print $2}' /proc/$pid/status)"
}
pids() {
    DPID=$(pidof myna-desktop | awk '{print $1}')
    PPID_PW=$(pidof pipewire | awk '{print $1}')
    IPID=$(pidof ibus-daemon | awk '{print $1}')
}
pids
{ fd_dump idle-0 "$DPID" desktop; fd_dump idle-0 "$PPID_PW" pipewire; fd_dump idle-0 "$IPID" ibus; } | tee -a out/steps.log
base=$(ls /proc/$DPID/fd | wc -l)
for i in $(seq "$(cat ./cycles 2>/dev/null || echo 20)"); do
    clear_field
    toggle; waiting 60 state_is recording
    ( sleep 0.5; clip_once en-sentence.wav ) &
    sleep 2
    pids
    { fd_dump rec-$i "$DPID" desktop; fd_dump rec-$i "$PPID_PW" pipewire; } | tee -a out/steps.log
    wait
    toggle; waiting 60 state_is idle
    sleep 1; { fd_dump stop1-$i "$DPID" desktop; } | tee -a out/steps.log
    sleep 2; { fd_dump stop3-$i "$DPID" desktop; } | tee -a out/steps.log
    sleep 5
    { fd_dump stop8-$i "$DPID" desktop; fd_dump stop8-$i "$PPID_PW" pipewire; fd_dump stop8-$i "$IPID" ibus; } | tee -a out/steps.log
    after=$(ls /proc/$DPID/fd | wc -l)
    [ "$after" -le "$base" ] || fail "cycle $i: $after descriptors 8 s after the stop, $base before the first dictation"
done
log "typed: '$(typed)'"
exit $FAILED
