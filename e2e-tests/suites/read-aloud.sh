#!/usr/bin/env bash
# snapshot: rig
# shard: 3
# Read aloud on the installed snaps, on the real models: the ready-made
# Interpreter types English and speaks Spanish in a myna-piper voice;
# deleted and added again it still does, and when the voice snap is what
# stopped, a control says so. With no translate step on the Read aloud
# output (the language the graph delivers is English) it speaks in an
# English voice.
#
#   1. myna-piper with a Spanish voice, a Spanish pair, the Interpreter
#      stored as Settings stores it and in use
#   2. the voice snap answers (the control), then a dictation types English
#      and is read aloud
#   3. the Interpreter is deleted and added again, as Settings does; the
#      same control and dictation
#   4. the Interpreter read aloud in English, with no translate step: the
#      dictation is read in the English voice
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
WORDS='carrie|kerry|letters|devil|wrinkles|get away|brow'
INTERPRETER='{"id":"interpreter","name":"Interpreter","kind":"dictation","preset":"interpreter","source":{"kind":"default-mic"},"model":{},"steps":[],"outputs":[{"sink":{"kind":"type"}},{"sink":{"kind":"speak"},"steps":[{"task":"text.translate","on":true,"params":{"to":"es"}}]}]}'
INTERPRETER_EN='{"id":"interpreter","name":"Interpreter","kind":"dictation","preset":"interpreter","source":{"kind":"default-mic"},"model":{},"steps":[],"outputs":[{"sink":{"kind":"type"}},{"sink":{"kind":"speak"}}]}'
# The voice a dictation is read in.
VOICE=es_ES-davefx-medium
# Myna's read-aloud stream, playing.
STREAM='pw-dump | jq -e ".[] | select(.info.props[\"node.name\"] == \"myna-speech\" and .info.state == \"running\")"'

step() { echo "-- $1. $2"; }
dict() { on "$LIB; $1"; }
assert_dict() {
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
# A speech stream runs within $1 seconds.
speaks_within() { echo "end=\$((\$(date +%s) + $1)); until $STREAM >/dev/null 2>&1; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 0.2; done"; }
control() {
    assert_on "$1: the voice snap lists its Spanish voice (the control)" \
        'python3 -I myna-shot/voices.py | grep -q es_ES-davefx'
}
dictate() {
    assert_dict "the daemon is idle before the dictation" 'wait_until 90 dictation_state_is idle'
    assert_dict "the field is cleared" 'field_clear'
    assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
    SINCE=$(on 'date "+%F %T"')
    # shellcheck disable=SC2016 # expands in the VM
    dict 'echo "$(date +%T.%N) toggle" >> myna-shot/out/said.log; dictation_toggle'
    assert_dict "recording" 'wait_until 90 dictation_state_is recording'
    assert_dict "the daemon hears the clip" 'wait_until 20 dictation_hears_audio'
    sleep 12
    dict 'if dictation_state_is recording || dictation_state_is loading; then dictation_toggle; fi'
    assert_on "$1: the dictation is read aloud" "$(speaks_within 40)"
    assert_soon "$1: in the $VOICE voice" "$(voice_read "$VOICE")"
    assert_dict "idle after the stop" 'wait_until 90 dictation_state_is idle'
    assert_dict "$1: English is in the field" "words() { field_get plain | grep -qiE '$WORDS'; }; wait_until 20 words"
    dict "echo \"\$(date +%T.%N) $1 typed: \$(field_get plain)\" >> myna-shot/out/said.log"
    on "journalctl --user -u snap.myna.myna.service --no-pager -o short-precise | grep -iE 'read aloud|process' | tail -5 > myna-shot/out/speech-$2.log; true" >/dev/null 2>&1
    sleep 2
}

step 0 "the rig: a voice, a Spanish pair, a virtual microphone, the field app"
if install_voices voice-es-es-davefx voice-en-us-ljspeech; then
    echo "PASS: myna-piper with a Spanish and an English voice is installed"
else
    echo "FAIL: myna-piper with a Spanish and an English voice is installed"; FAILED=1
fi
assert_on "myna-translation and the English to Spanish pair are installed and connected" \
    "sudo snap install myna-translation $BACKEND_CHANNEL_OPT && sudo snap install myna-translation+model-translate-en-es $BACKEND_CHANNEL_OPT && sudo snap connect myna:backend myna-translation:provider && systemctl --user restart snap.myna.myna.service"
on 'mkdir -p myna-shot/out' >/dev/null 2>&1
lxc file push --uid 1000 --gid 1000 "$(dirname "$0")/../../tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
# shellcheck disable=SC2016 # expands in the VM
dict 'mic_start myna-shot/speech.wav; echo "$(date +%T.%N) mic start" >> myna-shot/out/said.log'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_on "the Interpreter is stored and in use" \
    "$EDIT add '$INTERPRETER' set active-dictation-graph \"'interpreter'\""
assert_dict "the daemon is idle" 'wait_until 60 dictation_state_is idle'

# shellcheck disable=SC2016 # expands in the VM
on 'setsid bash -c ". myna-shot/dictation-lib.sh; while :; do echo \"\$(date +%T.%N) \$(dictation_prop State)\"; sleep 0.5; done" >myna-shot/out/state.log 2>&1 </dev/null &' >/dev/null 2>&1

step 1 "the ready-made Interpreter"
control "first"
dictate first first
echo "first: $(on 'cat myna-shot/out/speech-first.log' 2>/dev/null)"

step 2 "deleted and added again"
t0=$(date +%s)
assert_on "the Interpreter is deleted" "$EDIT remove interpreter && ! $EDIT list | grep -q interpreter"
sleep 3
assert_on "the Interpreter is added again and in use" \
    "$EDIT add '$INTERPRETER' set active-dictation-graph \"'interpreter'\""
sleep 3
assert_dict "the daemon is idle" 'wait_until 60 dictation_state_is idle'
control "again"
dictate again again
control "again, second"
dictate "again, second" again2
echo "re-add journey: $(($(date +%s) - t0)) s"
step 3 "read aloud in English"
assert_on "the Interpreter reads aloud in English" \
    "$EDIT remove interpreter && $EDIT add '$INTERPRETER_EN' set active-dictation-graph \"'interpreter'\""
sleep 3
assert_dict "the daemon is idle" 'wait_until 60 dictation_state_is idle'
assert_on "the voice snap lists its English voice (the control)" \
    'python3 -I myna-shot/voices.py | grep -q en_US-ljspeech'
VOICE=en_US-ljspeech-medium
dictate "english" english

on 'journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > myna-shot/out/daemon.log 2>&1; sudo journalctl -u snap.myna-piper.server.service --no-pager > myna-shot/out/piper.log; true' >/dev/null 2>&1
suite_status
