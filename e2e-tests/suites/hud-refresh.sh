#!/usr/bin/env bash
# snapshot: dictation
# desktops: xubuntu kde
# shard: 4
# requires: E2E_MYNA_SNAP
# A refresh of the myna snap goes through with the desktop up, and costs the
# pill nothing when none is waiting (#38): snapd will not refresh a snap with
# an app running, the HUD and the captions window are apps, and they used to
# stay up all session.
#
# The HUD host asks snapd whether it holds a refresh back for running apps
# (a `refresh-inhibit` on the snap). The suite answers for snapd with a
# stand-in socket (tools/fake-snapd.py), since a sideloaded snap has no store
# refresh to wait for.
#
#   1. nothing held: the HUD and the captions window stay up through an idle
#      stretch longer than the quit period, and the pill follows the press
#      as fast as it ever does (timed twice each way)
#   2. while the pill shows, the sideloaded revision is refused with
#      "has running apps" (the control: the suite sees what it claims)
#   3. refresh held: both quit by themselves at the next hidden moment, the
#      host keeps a pill registered with the daemon, and the sideloaded
#      revision goes in over the installed one, with nothing killed by hand
#   4. a dictation brings the pill back (timed), and it quits again after
#   5. the refresh let go: the HUD is resident again
#   6. the hold again: the daemon stays while another app of the snap runs,
#      steps aside once none does, and is started again when the hold is let
#      go with no refresh; a dictation then lands
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
SNAPD='$HOME/myna-shot/snapd.sock'
GONE='wait_until 90 sh -c "! pgrep -u $USER -x myna-hud"'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
evidence() {
    dict "cd myna-shot/out
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon-$1.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# press_to_pill: milliseconds from the press to a mapped pill, polled every
# 20 ms, so an upper bound by about that much.
press_to_pill() {
    dict 't0=$(date +%s%N); dictation_toggle
        until pill_shows; do sleep 0.02; [ $(( ($(date +%s%N) - t0) / 1000000 )) -lt 8000 ] || { echo none; exit 1; }; done
        echo $(( ($(date +%s%N) - t0) / 1000000 ))'
}
# one_dictation: a press for the pill, a press to stop, back to idle.
one_dictation() { # varname
    local ms
    ms=$(press_to_pill)
    printf -v "$1" '%s %s' "${!1}" "$ms"
    assert_dict "recording (the pill came after ${ms} ms)" 'wait_until 10 dictation_state_is recording'
    dict dictation_toggle
    assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'
}

echo "-- 0. the rig: a stand-in snapd, the HUD host"
on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the field app is up" 'field_start'
assert_dict "the stand-in snapd is up" \
    "rm -f $SNAPD.held; (setsid python3 myna-shot/fake-snapd.py $SNAPD >myna-shot/out/fake-snapd.log 2>&1 </dev/null &); wait_until 10 test -S $SNAPD"
assert_dict "the HUD host runs the HUD, asking the stand-in every 5 s" \
    "MYNA_SNAPD_SOCKET=$SNAPD MYNA_SNAPD_POLL_S=5 hud_host_start"
assert_dict "the HUD is registered with the daemon" 'wait_until 30 hud_registered'

echo "-- 1. nothing held: the HUD stays up, and the pill is as quick as ever"
cold=''
resident=''
for _ in 1 2; do
    one_dictation cold
    sleep 25
    assert_dict "the HUD is still up after an idle stretch" 'pgrep -u "$USER" -x myna-hud'
done
for _ in 1 2; do
    one_dictation resident
done
echo "  press to pill after an idle stretch (ms):$cold"
echo "  press to pill right after another (ms):$resident"
assert_dict "the captions window is still up" 'pgrep -u "$USER" -x myna-captions'

echo "-- 2. a refresh is refused while the HUD shows the pill"
dict dictation_toggle
assert_dict "recording" 'wait_until 10 dictation_state_is recording'
assert_dict "the pill shows" 'wait_until 10 pill_shows'
refused=$(on 'sudo snap install --dangerous /root/myna.snap 2>&1')
echo "$refused"
if grep -q 'has running apps' <<<"$refused"; then
    echo "PASS: snapd refuses the revision while an app runs"
else
    echo "FAIL: snapd refuses the revision while an app runs"; FAILED=1
fi
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'

echo "-- 3. a refresh held: the HUD and the captions window quit"
dict "touch $SNAPD.held"
t0=$(date +%s)
assert_dict "the HUD process exits" "$GONE"
assert_dict "the captions window's process exits too" 'wait_until 60 sh -c "! pgrep -u $USER -x myna-captions"'
echo "  both gone $(($(date +%s) - t0)) s after snapd held the refresh"
assert_dict "the daemon steps aside too, the last thing in snapd's way" \
    'wait_until 60 sh -c "! pgrep -u $USER -x myna-desktop"'
assert_dict "the host is still up" 'pgrep -u "$USER" -x myna-hud-host'
assert_dict "a pill is still registered with the daemon" 'hud_registered'
assert_on "the sideloaded revision is installed over the running one" \
    'sudo snap install --dangerous /root/myna.snap'
assert_dict "the daemon is back and idle" 'wait_until 60 dictation_state_is idle'

echo "-- 4. the pill comes back with the next dictation, and goes away again"
held=''
for _ in 1 2; do
    assert_dict "the HUD is gone" "$GONE"
    one_dictation held
done
echo "  press to pill, HUD not running (ms):$held"
assert_dict "the HUD quits again" "$GONE"

echo "-- 5. the refresh let go: the HUD is resident again"
dict "rm -f $SNAPD.held"
assert_dict "the HUD is back without a dictation" 'wait_until 60 pgrep -u "$USER" -x myna-hud'
assert_dict "the pill is registered" 'wait_until 30 hud_registered'
assert_dict "the HUD logged no GTK critical" 'hud_log_clean'
evidence 5

echo "-- 6. held, then let go without a refresh: the daemon comes back by itself"
# Another app of the snap, as a `myna` command left open in a terminal: with
# it running the daemon is not what holds the refresh, so it stays.
dict 'setsid snap run --shell myna -c "sleep 600" >/dev/null 2>&1 </dev/null & echo $! > myna-shot/sleeper.pid
    wait_until 20 sh -c "pgrep -u $USER -f \"[s]leep 600\""'
dict "touch $SNAPD.held"
assert_dict "the HUD goes" "$GONE"
dict 'sleep 20'
assert_dict "the daemon stays while another app of the snap runs" 'pgrep -u "$USER" -x myna-desktop'
dict 'pkill -u "$USER" -f "[s]leep 600"; true'
assert_dict "the daemon steps aside" 'wait_until 60 sh -c "! pgrep -u $USER -x myna-desktop"'
assert_dict "a press meanwhile fails cleanly, the daemon being away" \
    '! gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method com.canonical.Myna.Dictation.Toggle'
dict "rm -f $SNAPD.held"
assert_dict "the daemon is started again by the host" 'wait_until 90 pgrep -u "$USER" -x myna-desktop'
assert_dict "the daemon is idle" 'wait_until 60 dictation_state_is idle'
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
dict dictation_toggle
assert_dict "recording" 'wait_until 15 dictation_state_is recording'
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'

dict 'mic_stop' >/dev/null 2>&1
suite_status
