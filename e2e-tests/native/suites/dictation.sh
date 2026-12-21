#!/usr/bin/env bash
# Dictation end to end on a machine with no snapd: the installed daemon
# (myna-desktop.service, started by the session) -> a provider socket-activated
# by the first press -> IBus -> a text field (tools/field-app.py) in the real
# desktop session, asserted from the field's own report and the daemon's state.
# The scripted `fake` backend answers the first cases ("The quick brown fox"
# while recording, "jumps over the lazy dog." at the end), Whisper tiny the
# last.
#
#   1. a toggle dictates into a plain field
#   2. a password field receives nothing and the press is refused
#   3. focus moved away mid-utterance: the rest is dropped
#   4. `myna toggle` starts and stops a dictation, as a bound key's command does
#   5. (Xubuntu, Plasma) the HUD host the install autostarts draws the pill
#   6. Whisper tiny hears the microphone's speech and its words reach the field
# shellcheck disable=SC2016 # the assertions expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/../../suites/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
FIRST="The quick brown fox"
FULL="The quick brown fox jumps over the lazy dog."
LIB='. myna-shot/dictation-lib.sh'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
evidence() {
    dict "cd myna-shot/out
        cp field.json \"field-$1.json\" 2>/dev/null
        journalctl --user -u \"\$MYNA_UNIT\" --no-pager -o short-precise > daemon.log 2>&1
        { ibus address; ibus engine; } > ibus.txt 2>&1
        true" >/dev/null 2>&1
    return 0
}

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"

assert_on "precondition: no snapd on the machine" '! command -v snap && [ ! -e /var/lib/snapd ]'
assert_on "precondition: the daemon runs as the installed unit" 'systemctl --user is-active myna-desktop.service'
assert_dict "precondition: the daemon is idle" 'wait_until 20 dictation_state_is idle'
# The scripted backend alone: the session started Whisper's socket too.
assert_dict "the fake backend answers alone" \
    'systemctl --user stop myna-server@whisper.socket myna-server@whisper.service && systemctl --user start myna-server@fake.socket && daemon_restart'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
assert_dict "the virtual microphone is the default source" 'default_source_is myna-e2e-mic'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
assert_dict "the field app is up" 'field_start'
# GNOME starts in the Overview, where a new window is not focused.
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field is focused and the window active" 'field_focus plain'

echo "-- 1. a toggle dictates into a plain field"
assert_dict "the field starts empty" 'field_clear'
dict dictation_toggle
assert_dict "recording" 'wait_until 20 dictation_state_is recording'
assert_dict "the microphone's audio reaches the daemon" 'wait_until 10 dictation_hears_audio'
assert_dict "the first segment lands while recording" "wait_until 10 field_is plain '$FIRST'"
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
assert_dict "no other field changed" 'field_is other "" && field_is secret ""'
evidence 1

echo "-- 2. a password field receives nothing"
assert_dict "the field is cleared" 'field_clear'
assert_dict "the password field is focused" 'field_focus secret'
dict dictation_toggle
assert_dict "the press is refused (error state)" 'wait_until 10 dictation_state_is error'
assert_dict "the daemon says why" \
    "journalctl --user -u myna-desktop.service --no-pager -n 20 | grep -q 'focused field is secure'"
assert_dict "nothing reached any field" \
    'sleep 2; field_is plain "" && field_is other "" && field_is secret ""'
evidence 2

echo "-- 3. focus moved away mid-utterance"
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused" 'field_focus plain'
dict dictation_toggle
assert_dict "the first segment lands while recording" "wait_until 20 field_is plain '$FIRST'"
assert_dict "focus moves to the other field" 'field_focus other'
assert_dict "the utterance ends on the focus loss" 'wait_until 10 dictation_state_is idle'
assert_dict "the rest of the transcript was dropped" \
    "sleep 2; field_is plain '$FIRST' && field_is other ''"
evidence 3

echo "-- 4. myna toggle starts and stops a dictation"
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
assert_dict "myna toggle starts it" 'myna toggle && wait_until 20 dictation_state_is recording'
assert_dict "the first segment lands" "wait_until 10 field_is plain '$FIRST'"
assert_dict "myna toggle stops it" 'myna toggle && wait_until 10 dictation_state_is idle'
assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
evidence 4

HOSTED=''
case $DESKTOP in xubuntu) HOSTED=x11 ;; kde) HOSTED=layer-shell ;; esac
if [ -n "$HOSTED" ]; then
    echo "-- 5. the pill, drawn by the host the install autostarts"
    assert_dict "the installed HUD host started with the session" 'pgrep -u "$USER" -x myna-hud-host'
    assert_dict "the host's binary is the installed one" \
        '[ "$(readlink /proc/$(pgrep -u "$USER" -xo myna-hud-host)/exe)" = /usr/local/libexec/myna-config/myna-hud-host ]'
    assert_dict "the HUD runs as the session's kind of host ($HOSTED)" "wait_until 30 hud_host_kind_is $HOSTED"
    dict journal_mark
    dict 'daemon_restart'
    assert_dict "the HUD registered with the new daemon" 'wait_until 30 hud_registered'
    assert_dict "the toast watch is up" 'notify_watch_start'
    assert_dict "the field is cleared" 'field_clear'
    assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
    dict active_window_save
    dict dictation_toggle
    assert_dict "recording" 'wait_until 20 dictation_state_is recording'
    assert_dict "the first segment lands" "wait_until 10 field_is plain '$FIRST'"
    assert_dict "the pill shows while listening" 'wait_until 10 pill_shows'
    assert_dict "the pill is a no-focus window, bottom centre of the work area" 'pill_placed'
    assert_dict "the field app is still the active window" 'active_window_kept'
    assert_dict "the daemon did not fall back to a toast" 'no_myna_toast'
    dict 'checkpoint 01-listening'
    dict dictation_toggle
    assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
    assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
    assert_dict "the HUD logged no GTK critical" '! grep -q CRITICAL "$HOME/myna-shot/out/hud-host.log" 2>/dev/null'
    evidence 5
fi

echo "-- 6. Whisper tiny, from the microphone"
dict 'mic_stop' >/dev/null 2>&1
assert_dict "Whisper's socket answers alone" \
    'systemctl --user stop myna-server@fake.socket myna-server@fake.service && systemctl --user start myna-server@whisper.socket && daemon_restart'
dict 'mic_start myna-shot/en-sentence.wav'
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
dict dictation_toggle
# Whisper commits when the utterance ends; its model loads on the first press.
assert_dict "recording" 'wait_until 60 dictation_state_is recording'
assert_dict "the microphone's audio reaches the daemon" 'wait_until 10 dictation_hears_audio'
dict 'sleep 6'
dict dictation_toggle
assert_dict "idle once the model has answered" 'wait_until 90 dictation_state_is idle'
assert_dict "the model's words reached the field" 'field_has plain "quick brown fox"'
assert_dict "the whole sentence is in the field" 'field_has plain "lazy dog"'
assert_dict "the other fields stayed empty" 'field_is other "" && field_is secret ""'
evidence 6
dict 'mic_stop; daemon_debug off' >/dev/null 2>&1
assert_on "no unit failed" '[ -z "$(systemctl --user --failed --no-legend)" ] || { systemctl --user --failed --no-pager; exit 1; }'

suite_status
