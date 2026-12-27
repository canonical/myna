#!/usr/bin/env bash
# snapshot: dictation
# desktops: xubuntu kde
# shard: 4
# requires: E2E_MYNA_SNAP
# A refresh of the myna snap goes through with the desktop up (#38): snapd
# will not refresh a snap with an app running, the HUD is an app, and it used
# to stay up all session.
#
#   1. while the HUD shows the pill, the sideloaded revision is refused with
#      "has running apps (hud)" (the control: the suite sees what it claims)
#   2. the HUD quits by itself once the pill has been hidden for a while, and
#      the host keeps a pill registered with the daemon meanwhile
#   3. the sideloaded revision then goes in over the installed one, as an
#      auto-refresh does, with nothing killed by hand
#   4. the next dictation brings the pill back; how long after the press,
#      three times with the HUD gone and three with it up, is printed
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'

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

echo "-- 0. the rig: the HUD host"
on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the field app is up" 'field_start'
assert_dict "the HUD host runs the HUD" 'hud_host_start'
assert_dict "the HUD is registered with the daemon" 'wait_until 30 hud_registered'

echo "-- 1. a refresh is refused while the HUD shows the pill"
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

echo "-- 2. the HUD quits by itself"
assert_dict "the pill is gone" 'wait_until 10 pill_gone'
t0=$(date +%s)
assert_dict "the HUD process exits" 'wait_until 60 sh -c "! pgrep -u $USER -x myna-hud"'
assert_dict "the captions window's process exits too" 'wait_until 60 sh -c "! pgrep -u $USER -x myna-captions"'
echo "  the HUD ran $(($(date +%s) - t0)) s more after the pill went"
assert_dict "the host is still up" 'pgrep -u "$USER" -x myna-hud-host'
assert_dict "a pill is still registered with the daemon" 'hud_registered'

echo "-- 3. the refresh goes through"
assert_on "the sideloaded revision is installed over the running one" \
    'sudo snap install --dangerous /root/myna.snap'
assert_dict "the daemon is back and idle" 'wait_until 60 dictation_state_is idle'

echo "-- 4. the pill comes back with the next dictation"
# Three presses on a HUD that is not running, each after it quit again, then
# three on one that is: the difference is what quitting costs the pill.
cold=''
warm=''
for _ in 1 2 3; do
    assert_dict "the HUD quit again" 'wait_until 90 sh -c "! pgrep -u $USER -x myna-hud"'
    ms=$(press_to_pill)
    cold="$cold $ms"
    assert_dict "recording (the pill came back after ${ms} ms)" 'wait_until 10 dictation_state_is recording'
    dict dictation_toggle
    assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'
done
for _ in 1 2 3; do
    assert_dict "the pill goes" 'wait_until 10 pill_gone'
    ms=$(press_to_pill)
    warm="$warm $ms"
    dict dictation_toggle
    assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'
done
echo "  press to pill, HUD not running (ms):$cold"
echo "  press to pill, HUD running (ms):$warm"
assert_dict "the HUD logged no GTK critical" 'hud_log_clean'
evidence 4

dict 'mic_stop' >/dev/null 2>&1
suite_status
