#!/usr/bin/env bash
# snapshot: dictation
# desktops: gnome kde
# shard: 18
# requires: E2E_MYNA_SNAP E2E_MYNA_DEB
# Dictation through fcitx5, as a Chinese user has it: fcitx5 with pinyin is the
# session's input method before Myna's package is there. The confined daemon,
# the addon from the installed deb and the archive's fcitx5, into the field app
# (GTK4 on GNOME, Qt on Plasma), asserted from the field's own report.
#
#   1. the running fcitx5 has no addon; restarted the way Myna Settings does
#      it (by KWin on Plasma, as a login does), it loads the one the deb
#      installed
#   2. a toggle dictates into a plain field, and pinyin is still the engine
#   3. a password field receives nothing and the press is refused
#   4. focus moved away mid-utterance: the rest is dropped
#   5. the backend streaming: the hypothesis is never left in the field
#   6. fcitx5 restarts: the next dictation goes through the new one
#   7. the daemon restarts: the addon finds it again
#   8. pinyin half typed when a dictation lands is kept, and typed after it.
#      After the cases above: KWin lets no window of the field app take focus
#      from one a person has just typed in
#   9. fcitx5 quits: dictation goes through IBus again (GNOME, which starts its
#      own IBus daemon)
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
FIRST="The quick brown fox"
FULL="The quick brown fox jumps over the lazy dog."
LIB='. myna-shot/dictation-lib.sh; . myna-shot/fcitx5-lib.sh'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
evidence() {
    dict "cd myna-shot/out
        cp field.json \"field-$1.json\" 2>/dev/null
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# Dictate the whole clip into the focused field and wait for the daemon.
DICTATE='dictation_toggle && wait_until 10 dictation_state_is recording && wait_until 10 dictation_hears_audio'

PROXY=$(apt_proxy)
APT="sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY}"
on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"

echo "-- 1. fcitx5 is the input method, then Myna's package comes"
assert_on "fcitx5 and pinyin are installed" \
    "sudo apt-get update -qq; $APT fcitx5 fcitx5-chinese-addons fcitx5-frontend-gtk4 fcitx5-frontend-qt6"
assert_dict "fcitx5 runs as the session's input method" 'fcitx5_start'
assert_dict "control: it has no addon" '! fcitx5_has_addon'
assert_on "the myna-config deb installs" "$APT /root/myna-config.deb"
assert_dict "fcitx5 restarts as Settings restarts it" 'fcitx5_restart'
assert_dict "it has loaded Myna's addon" 'wait_until 20 fcitx5_has_addon'
assert_dict "the daemon says it types through fcitx5" 'wait_until 40 fcitx5_connected 1'

assert_on "precondition: the daemon is idle" "$LIB; wait_until 20 dictation_state_is idle"
assert_dict "the virtual microphone is the default source" \
    'mic_make_default; default_source_is myna-e2e-mic'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused and the window active" 'field_focus plain'
assert_dict "precondition: fcitx5 has the focused field" 'field_fresh'
assert_dict "pinyin is the engine" 'fcitx5_pinyin_on'

echo "-- 2. a toggle dictates into a plain field"
dict dictation_toggle
assert_dict "recording" 'wait_until 10 dictation_state_is recording'
assert_dict "the first segment lands while recording" "wait_until 10 field_is plain '$FIRST'"
dict dictation_toggle
assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
assert_dict "no other field changed" 'field_is other "" && field_is secret ""'
assert_dict "pinyin is still the engine" 'fcitx5_engine_is pinyin'
evidence 2

echo "-- 3. a password field receives nothing"
assert_dict "the password field is focused" 'wait_until 10 dictation_state_is idle; field_clear; field_focus secret'
dict dictation_toggle
assert_dict "the press is refused (error state)" 'wait_until 10 dictation_state_is error'
assert_dict "the daemon says why" \
    "journalctl --user -u snap.myna.myna.service --no-pager -n 20 | grep -q 'focused field is secure'"
assert_dict "nothing reached any field" \
    'sleep 2; field_is plain "" && field_is other "" && field_is secret ""'
evidence 3

echo "-- 4. focus moved away mid-utterance"
assert_dict "the plain field is focused" 'wait_until 10 dictation_state_is idle; field_fresh'
dict dictation_toggle
assert_dict "the first segment lands while recording" "wait_until 10 field_is plain '$FIRST'"
assert_dict "focus moves to the other field" 'field_focus other'
assert_dict "the utterance ends on the focus loss" 'wait_until 10 dictation_state_is idle'
assert_dict "the rest of the transcript was dropped" \
    "sleep 2; field_is plain '$FIRST' && field_is other ''"
evidence 4

echo "-- 5. a streaming backend's hypothesis"
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
assert_dict "the fake backend streams" 'fake_streaming true'
assert_dict "the addon found the new daemon" 'wait_until 40 fcitx5_connected'
assert_dict "the plain field is focused afresh" 'field_fresh'
dict journal_mark
assert_dict "a dictation runs" "$DICTATE && wait_until 10 field_is plain '$FIRST'"
dict dictation_toggle
assert_dict "the whole transcript, not the hypothesis, is in the field" "wait_until 10 field_is plain '$FULL'"
# shellcheck disable=SC2016 # expands in the VM
assert_dict "the hypothesis went out as preedit" '[ "$(journal_count "inject: preedit(")" -ge 1 ]'
evidence 5

echo "-- 6. fcitx5 restarts"
assert_dict "fcitx5 restarts" 'wait_until 10 dictation_state_is idle; fcitx5_restart && wait_until 40 fcitx5_connected'
assert_dict "the plain field is focused afresh" 'field_fresh'
assert_dict "a dictation lands through the new one" \
    "$DICTATE && wait_until 10 field_is plain '$FIRST' && dictation_toggle && wait_until 10 field_is plain '$FULL'"
evidence 6

echo "-- 7. the daemon restarts"
assert_dict "the addon finds the new daemon" \
    'wait_until 10 dictation_state_is idle; daemon_debug off && wait_until 40 fcitx5_connected'
assert_dict "the plain field is focused afresh" 'field_fresh'
assert_dict "a dictation lands" \
    "$DICTATE && wait_until 10 field_is plain '$FIRST' && dictation_toggle && wait_until 10 field_is plain '$FULL'"
evidence 7

echo "-- 8. half-typed pinyin is kept"
assert_dict "the plain field is focused afresh" 'field_fresh && fcitx5_pinyin_on'
assert_dict "pinyin is being composed, nothing typed yet" 'keys_type nihao; sleep 1; field_is plain ""'
dict dictation_toggle
assert_dict "the first segment lands" "wait_until 10 field_is plain '$FIRST'"
dict dictation_toggle
assert_dict "the transcript lands" "wait_until 10 field_is plain '$FULL'; wait_until 10 dictation_state_is idle"
assert_dict "the composition is still there to pick from" "key space; wait_until 5 field_is plain '$FULL你好'"
evidence 8

if [ "$DESKTOP" = gnome ]; then
    echo "-- 9. fcitx5 quits"
    assert_dict "IBus is the session's input method again" 'wait_until 10 dictation_state_is idle; fcitx5_quit'
    assert_dict "the plain field is focused afresh" 'field_clear; field_focus other && field_focus plain'
    assert_dict "a dictation lands through IBus" \
        "$DICTATE && wait_until 10 field_is plain '$FIRST' && dictation_toggle && wait_until 10 field_is plain '$FULL'"
    evidence 9
fi

dict 'mic_stop; fake_streaming false' >/dev/null 2>&1
suite_status
