#!/usr/bin/env bash
# snapshot: dictation
# shard: 27
# requires: E2E_MYNA_SNAP
# A dictation the daemon is taken from, and what the person finds after:
#
#   1. the daemon restarts mid-dictation: it comes back idle, what was typed
#      before is in the field once and not again, and the next dictation works
#   2. the myna snap is refreshed mid-dictation (the sideloaded revision over
#      the installed one, which stops the daemon and starts it as an
#      auto-refresh does): the same three things
#   3. the daemon is SIGKILLed mid-dictation (a crash or an OOM kill): the
#      same, and the person's IBus engine is global again, not the dead
#      daemon's myna-stt
#   4. the daemon is SIGKILLed the instant the press starts a dictation
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
FULL="The quick brown fox jumps over the lazy dog."
LIB='. myna-shot/dictation-lib.sh'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
evidence() {
    dict "cd myna-shot/out
        cp field.json \"field-$1.json\" 2>/dev/null
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon-$1.log 2>&1
        true" >/dev/null 2>&1
    return 0
}

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
# GNOME starts in the Overview, where a new window is not focused.
dict 'key escape'
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused and the window active" 'field_focus plain'
assert_dict "a dictation works before" \
    'field_clear && dictation_toggle && wait_until 10 dictation_state_is recording && dictation_toggle && wait_until 10 dictation_state_is idle'

# interrupted NAME COMMAND [AT]: the interruption mid-dictation (AT unset) or
# at the press (AT press), and what follows.
interrupted() {
    local name=$1 command=$2 at=${3:-mid}
    dict 'session_env; ibus engine > myna-shot/out/engine-before'
    assert_dict "an IBus engine is global before" '[ -s myna-shot/out/engine-before ]'
    assert_dict "the field is cleared and focused afresh" 'field_clear && field_focus other && field_focus plain'
    dict dictation_toggle
    if [ "$at" = press ]; then
        dict 'field_get plain > myna-shot/out/before-text'
    else
        assert_dict "recording" 'wait_until 10 dictation_state_is recording'
        assert_dict "the first words land while recording" "wait_until 20 field_has plain 'quick brown fox'"
        dict 'field_get plain > myna-shot/out/before-text'
    fi
    assert_dict "$name" "$command"
    assert_dict "the daemon is back and idle" 'wait_until 60 dictation_state_is idle'
    assert_dict "the person's IBus engine is global again" \
        'session_env; wait_until 10 sh -c "[ \"\$(ibus engine)\" = \"\$(cat myna-shot/out/engine-before)\" ]"'
    echo "  IBus engine before: $(dict 'cat myna-shot/out/engine-before' 2>&1) now: $(dict 'session_env; ibus engine 2>&1 | tail -1' 2>&1)"
    [ "$at" = press ] || assert_dict "what was typed before is in the field once" 'field_has_once plain "quick brown fox"'
    # shellcheck disable=SC2016 # expands in the VM
    assert_dict "nothing typed before was lost" \
        '[[ "$(field_get plain)" == "$(cat myna-shot/out/before-text)"* ]]'
    assert_dict "the field is cleared and focused" 'field_clear && field_focus other && field_focus plain'
    dict dictation_toggle
    assert_dict "the next dictation records" 'wait_until 20 dictation_state_is recording'
    assert_dict "the microphone's audio reaches the daemon" 'wait_until 10 dictation_hears_audio'
    dict dictation_toggle
    assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
    assert_dict "the whole transcript is in the field, once" "wait_until 10 field_is plain '$FULL'"
}

echo "-- 1. the daemon restarts in the middle of a dictation"
interrupted "the daemon is restarted" 'systemctl --user restart snap.myna.myna.service'
evidence 1

echo "-- 2. the snap is refreshed in the middle of a dictation"
# The sideload run-suite installed: a new revision over the old, as a refresh.
# snapd refuses while the HUD runs (#38, on stonking's snapd), and the shell
# respawns the HUD while the daemon is up: the daemon stops first, as a
# refresh stops it, then the HUD goes, then the new revision goes in.
interrupted "the snap is refreshed" 'systemctl --user stop snap.myna.myna.service; for _ in $(seq 20); do pkill -x myna-hud-host; pkill -x myna-hud; pgrep -x myna-hud >/dev/null || break; sleep 0.5; done; sudo snap install --dangerous /root/myna.snap && systemctl --user start snap.myna.myna.service'
evidence 2

echo "-- 3. the daemon is SIGKILLed in the middle of a dictation"
interrupted "the daemon is killed" 'kill -9 "$(systemctl --user show -p MainPID --value snap.myna.myna.service)"'
evidence 3

echo "-- 4. the daemon is SIGKILLed as the press starts a dictation"
interrupted "the daemon is killed at the press" 'kill -9 "$(systemctl --user show -p MainPID --value snap.myna.myna.service)"' press
evidence 4

suite_status
