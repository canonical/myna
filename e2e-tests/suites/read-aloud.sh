#!/usr/bin/env bash
# snapshot: rig
# shard: 2
# Read aloud on the installed snap, on the real models, with a positive
# control before every dictation: the ready-made Interpreter types English
# and speaks Spanish; deleted and added again it still does, and when the
# speech service is the one that stopped, a control says so.
#
#   1. speech-dispatcher with a voice, a Spanish pair, the Interpreter
#      stored as Settings stores it and in use
#   2. a control speaks, then a dictation types English and is read aloud
#   3. the Interpreter is deleted and added again, as Settings does; the
#      same control and dictation
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
WORDS='carrie|letters|devil|wrinkles|get away|brow'
INTERPRETER='{"id":"interpreter","name":"Interpreter","kind":"dictation","preset":"interpreter","source":{"kind":"default-mic"},"model":{},"steps":[],"outputs":[{"sink":{"kind":"type"}},{"sink":{"kind":"speak"},"steps":[{"task":"text.translate","on":true,"params":{"to":"es"}}]}]}'
# A speech stream on the graph: speech-dispatcher's espeak-ng module playing.
STREAM='pw-dump | jq -e ".[] | select(.info.props[\"application.name\"] == \"speech-dispatcher-espeak-ng\" and .info.state == \"running\")"'

step() { echo "-- $1. $2"; }
dict() { on "$LIB; $1"; }
assert_dict() {
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
# A speech stream runs within $1 seconds.
speaks_within() { echo "end=\$((\$(date +%s) + $1)); until $STREAM >/dev/null 2>&1; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 0.2; done"; }
control() {
    on "systemctl --user start speech-dispatcher.socket; pkill -x spd-say; ( spd-say -w 'one two three four five six seven eight' >/dev/null 2>&1 & )" >/dev/null 2>&1
    assert_on "$1: spd-say by hand makes a speech stream (the control)" "$(speaks_within 10)"
    on 'pkill -x spd-say; spd-say -S; sleep 3; true' >/dev/null 2>&1
}
dictate() {
    assert_dict "the daemon is idle before the dictation" 'wait_until 90 dictation_state_is idle'
    assert_dict "the field is cleared" 'field_clear'
    assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
    # shellcheck disable=SC2016 # expands in the VM
    dict 'echo "$(date +%T.%N) toggle" >> myna-shot/out/said.log; dictation_toggle'
    assert_dict "recording" 'wait_until 90 dictation_state_is recording'
    assert_dict "the daemon hears the clip" 'wait_until 20 dictation_hears_audio'
    sleep 12
    dict 'if dictation_state_is recording || dictation_state_is loading; then dictation_toggle; fi'
    assert_on "$1: the dictation is read aloud" "$(speaks_within 40)"
    assert_dict "idle after the stop" 'wait_until 90 dictation_state_is idle'
    assert_dict "$1: English is in the field" "words() { field_get plain | grep -qiE '$WORDS'; }; wait_until 20 words"
    dict "echo \"\$(date +%T.%N) $1 typed: \$(field_get plain)\" >> myna-shot/out/said.log"
    on "journalctl --user -u snap.myna.myna.service --no-pager -o short-precise | grep -iE 'read aloud|speak|process' | tail -5 > myna-shot/out/speech-$2.log; true" >/dev/null 2>&1
    on 'pkill -x spd-say; spd-say -S; sleep 2; true' >/dev/null 2>&1
}

step 0 "the rig: a voice, a Spanish pair, a virtual microphone, the field app"
PROXY=$(apt_proxy)
assert_on "speech-dispatcher and a voice are installed" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} speech-dispatcher espeak-ng && systemctl --user start speech-dispatcher.socket"
assert_on "myna-translation and the English to Spanish pair are installed and connected" \
    "sudo snap install myna-translation --edge && sudo snap install myna-translation+model-translate-en-es --edge && sudo snap connect myna:backend myna-translation:provider && systemctl --user restart snap.myna.myna.service"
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
on 'journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > myna-shot/out/daemon.log 2>&1; ps aux | grep -E "speech|espeak" | grep -v grep > myna-shot/out/speech-procs.txt; true' >/dev/null 2>&1
suite_status
