#!/usr/bin/env bash
# snapshot: dictation
# shard: 10
# Microphones that come and go while the daemon dictates, on virtual PipeWire
# sources (lib: plug, unplug, default_source_set). Each case starts a
# dictation on a plugged-in source, changes the graph, and holds Myna to two
# promises: the dictation either carries on hearing audio or ends with a
# message (LastError, which the pill shows); sitting recording on silence
# with no message is the failure,
# and the dictation after it records and types the whole transcript.
#
#   1. the microphone dictated on is unplugged (the default falls back)
#   2. the default source is changed to another microphone
#   3. a Bluetooth-style profile switch: the source is replaced by another of
#      a different name, mono and 16 kHz, as A2DP to HFP does
#   4. every microphone is gone (no source left), then PipeWire comes back
#   5. PipeWire restarts mid-dictation
# The suspend and resume case is suspend-resume.sh's.
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
FIRST="The quick brown fox"
FULL="The quick brown fox jumps over the lazy dog."
LIB='. myna-shot/dictation-lib.sh'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
# focus_or_stop DESCRIPTION COMMAND: assert the field can be focused, and end the suite
# when it cannot: every step after this waits out its own timeout on a field
# that never takes the focus (a red run spent 14 minutes of one shard on that),
# and says nothing more than this FAIL.
focus_or_stop() {
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; return; fi
    echo "FAIL: $1"
    echo "FAIL: the field cannot be focused, so no case can run: stopping the suite"
    evidence stopped
    dict 'dictation_state_is recording && dictation_toggle; daemon_debug off; true' >/dev/null 2>&1
    exit 1
}
evidence() {
    dict "cd myna-shot/out
        cp field.json \"field-$1.json\" 2>/dev/null
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon-$1.log 2>&1
        pw-dump > pw-$1.json 2>&1
        true" >/dev/null 2>&1
    return 0
}

# start_on SOURCE: a dictation that hears SOURCE.
start_on() {
    assert_dict "the field is cleared" 'field_clear'
    focus_or_stop "the plain field is focused afresh" 'field_focus other && field_focus plain'
    assert_dict "$1 is the default source" "default_source_set $1; default_source_is $1"
    assert_dict "recording" 'dictation_start 15'
    assert_dict "the audio of $1 reaches the daemon" 'wait_until 10 dictation_hears_audio'
}

# next_dictation LABEL: a whole dictation on the e2e microphone, after a case.
next_dictation() {
    local label=$1
    # The next dictation, on the e2e microphone.
    assert_dict "$label: the e2e microphone is the default" 'default_source_set myna-e2e-mic; default_source_is myna-e2e-mic'
    assert_dict "$label: the field is cleared" 'field_clear'
    # Refocused: GNOME Shell keeps a cleared field's old surrounding text
    # until focus moves, so a dictation straight after would open with a space.
    focus_or_stop "$label: the plain field is focused afresh" 'field_focus other && field_focus plain'
    assert_dict "$label: the next dictation records" 'dictation_start 20'
    assert_dict "$label: the next dictation hears audio" 'wait_until 10 dictation_hears_audio'
    assert_dict "$label: the next dictation types its first words" "wait_until 15 field_is plain '$FIRST'"
    assert_dict "$label: and stops" 'dictation_stop; wait_until 15 dictation_state_is idle'
    assert_dict "$label: the whole transcript is in the field" "wait_until 15 field_is plain '$FULL'"
}

# after LABEL SECONDS [RESTORE [MESSAGE]]: what the dictation did once the
# graph changed, and the dictation after it, once RESTORE (a VM command that
# brings the graph back) has run. With MESSAGE, the dictation must have ended,
# with a message that says it.
after() {
    local label=$1 outcome want=${4:-}
    outcome=$(on "$LIB; chaos_outcome $label $2" 2>/dev/null | tail -n1)
    echo "outcome of $label: $outcome"
    dict "tail -n 3 myna-shot/out/chaos-$label.log; journalctl --user -u snap.myna.myna.service --no-pager -o cat | grep -E 'capture|audio|ctrl:' | tail -n 6 | cut -c1-200" 2>&1 | sed "s/^/  [$label] /"
    case $outcome in
        carried-on)
            if [ -z "$want" ]; then echo "PASS: $label: the dictation carries on hearing audio"
            else echo "FAIL: $label: carried on, expected it to end saying '$want'"; FAILED=1; fi ;;
        ended:* | silent)
            if dict "chaos_message '$want'" >/dev/null 2>&1; then echo "PASS: $label: $outcome, with a message"; else echo "FAIL: $label: $outcome with no message"; FAILED=1; fi ;;
        *) echo "FAIL: $label: $outcome"; FAILED=1 ;;
    esac
    dict 'dictation_state_is recording && dictation_toggle; true' >/dev/null 2>&1
    assert_dict "$label: idle" 'dictation_idle 20'
    evidence "$label"
    [ -z "${3:-}" ] || dict "$3" >/dev/null 2>&1
    next_dictation "$label"
}

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "precondition: the backend is the fake" \
    'snap connections myna | grep -q "myna:backend.*myna-fake-backend:provider"'
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the field app is up" 'field_start'
focus_or_stop "the field is focused and the window active" 'field_focus plain'
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'

echo "-- 1. the microphone dictated on is unplugged"
dict 'plug usbmic' >/dev/null 2>&1
start_on usbmic
dict 'unplug usbmic' >/dev/null 2>&1
after unplug 12

echo "-- 2. the default source is changed mid-dictation"
dict 'plug usbmic; plug headset' >/dev/null 2>&1
start_on usbmic
dict 'default_source_set headset' >/dev/null 2>&1
after default-change 12
dict 'unplug usbmic; unplug headset' >/dev/null 2>&1

echo "-- 3. a Bluetooth profile switch replaces the source"
dict 'plug bt-a2dp' >/dev/null 2>&1
start_on bt-a2dp
dict 'unplug bt-a2dp; plug bt-hfp MONO 16000; default_source_set bt-hfp' >/dev/null 2>&1
after bt-switch 12
dict 'unplug bt-hfp' >/dev/null 2>&1

echo "-- 4. every microphone is gone"
start_on myna-e2e-mic
dict 'pw-cli destroy "$(node_id myna-e2e-mic)"; true' >/dev/null 2>&1
assert_dict "no source is left" '! pw-dump | jq -e ".[]|select(.info.props[\"media.class\"]==\"Audio/Source\")" >/dev/null'
after no-microphone 15 'pipewire_restart'

echo "-- 5. PipeWire restarts mid-dictation"
start_on myna-e2e-mic
dict 'pipewire_restart' >/dev/null 2>&1
after pipewire-restart 20 '' 'audio service restarted'

echo "-- 6. the graph has no source and no sink"
dict 'systemctl --user stop wireplumber pipewire-pulse.socket pipewire-pulse; sleep 1; mic_stop; for id in $(pw-dump | jq -r ".[]|select((.info.props[\"media.class\"]//\"\")|test(\"^Audio/(Source|Sink)\"))|.id"); do pw-cli destroy $id; done; pw-dump | jq -r ".[]|select(.info.props[\"media.class\"]//empty|test(\"^Audio/\"))|[.id,.info.props[\"media.class\"],.info.props[\"node.name\"]]|@tsv"' 2>&1 | sed 's/^/  [no-source graph] /'
assert_dict "no source and no sink is left" '! pw-dump | jq -e ".[]|select((.info.props[\"media.class\"]//\"\")|test(\"^Audio/(Source|Sink)\"))" >/dev/null'
assert_dict "the field is cleared" 'field_clear'
dict 'dictation_toggle; true' >/dev/null 2>&1
assert_dict "the dictation says there is no microphone" "wait_until 15 chaos_message 'No microphone'"
assert_dict "and is not recording silence" '! dictation_state_is recording'
evidence no-source
dict 'pipewire_restart' >/dev/null 2>&1
# The step above stopped the microphone's player: the graph is back, the speech must be too.
# Without it the level this case waits for was the start cue's, which a quieter cue set misses.
dict 'mic_stop; mic_start myna-shot/speech.wav' >/dev/null 2>&1
assert_dict "no-source: idle" 'dictation_idle 20'
next_dictation no-source

dict 'mic_stop; daemon_debug off' >/dev/null 2>&1
suite_status
