#!/usr/bin/env bash
# snapshot: dictation
# shard: 11
# A setup's own shortcut and its outputs, end to end: the keys recorded in
# Settings, the desktop's binding, and a press that runs that setup.
#
#   1. a new setup records its own shortcut in Settings (Record Shortcut):
#      it is stored, and bound in the desktop's own shortcut store to the
#      daemon's ToggleSetup for that setup
#   2. pressing the keys on the real seat starts a dictation with that
#      setup, not the one the dictation shortcut runs
#   3. its output set to Save to a File: the text lands in
#      the file picked in the chooser and nothing is typed
#   4. its output set to Read aloud: the myna-piper snap reads the text,
#      after the microphone closed, on Myna's own PipeWire stream
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
FULL="The quick brown fox jumps over the lazy dog."
LIB='. myna-shot/dictation-lib.sh'
S=shots/triggers
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
HISTORY='$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl'
# shellcheck disable=SC2016 # expands in the VM
SAVED='$HOME/Documents/dictations.txt'
# shellcheck disable=SC2016 # expands in the VM, whose steps run in myna-shot
INLIB='. $HOME/myna-shot/dictation-lib.sh'
PICKED=/home/ubuntu/Documents/dictations.txt
# shellcheck disable=SC2016 # expands in the VM
PSHOT='$HOME/myna-shot/portal-shot.sh'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        grep -E '^(graphs|active-dictation-graph)=' $STORE > keyfile-$1.txt 2>&1
        cp $HISTORY history-$1.jsonl 2>/dev/null
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# The desktop's own store holds a binding that runs ToggleSetup.
# shellcheck disable=SC2016 # the commands expand in the VM
assert_setup_bound() {
    case $DESKTOP in
        gnome) assert_on "$1" \
            'dconf dump /org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/ | grep -q "ToggleSetup"' ;;
        xubuntu) assert_on "$1" \
            'xfconf-query -c xfce4-keyboard-shortcuts -lv | grep -E "^/commands/custom/<(Super|Alt)><(Super|Alt)>" | grep -q ToggleSetup' ;;
        kde) assert_on "$1" 'grep -rlq ToggleSetup "$HOME/.local/share/applications"' ;;
    esac
}

step 0 "the rig: the fake speech backend, a virtual microphone, the field app"
on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "precondition: the speech backend is the fake" \
    'snap connections myna | grep -q "myna:backend.*myna-fake-backend:provider"'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_on "the dictation language is English" "snap run myna.config set language en"

# These controls belong to the single open setup editor.
TRIGGER='trigger, choose another@toggle button'
# Myna's read-aloud stream, playing.
STREAM='pw-dump | jq -e ".[] | select(.info.props[\"node.name\"] == \"myna-speech\" and .info.state == \"running\")"'
# setup_id: the new setup's id in the store.
setup_id() { on 'python3 myna-shot/graph-id.py "New setup"'; }
# chain_ran NAME: the newest history line ran the setup of that name.
chain_ran() { printf "tail -n1 %s | jq -e '.chain[1] == \"%s\"'" "$HISTORY" "$1"; }
# press_keys STATE SECONDS: the setup's keys, and the daemon in STATE within
# the wait. KWin with IBus now and then hands the focused field a bare "n"
# and no shortcut (the first key after a focus change loses its modifiers,
# about 1 press in 25). That signature alone, the field gaining just an "n"
# while the daemon stays put, takes the "n" back and presses once more; the
# retry is logged.
# shellcheck disable=SC2016 # expands in the VM
press_keys() {
    dict "before=\$(field_get plain); key super+alt+n
        wait_until $2 dictation_state_is $1 && exit 0
        [ \"\$(field_get plain)\" = \"\${before}n\" ] || exit 1
        echo \"\$(date -u +%T) the keys reached the field as a bare n; pressed again\" >> myna-shot/out/press-retries.log
        key backspace; sleep 1; key super+alt+n
        wait_until $2 dictation_state_is $1" >/dev/null 2>&1
}
# One dictation by the setup's own keys: press, record, press, idle.
by_keys() {
    local since
    since=$(on 'date +%s')
    if press_keys recording 10; then echo "PASS: $1: the keys start a dictation"; else echo "FAIL: $1: the keys start a dictation"; FAILED=1; fi
    dict 'dictation_state_is recording' >/dev/null 2>&1 || dict "keys_report $since"
    sleep 2
}
stop_by_keys() {
    local since
    since=$(on 'date +%s')
    if press_keys idle 30; then echo "PASS: $1: the keys end it"; else echo "FAIL: $1: the keys end it"; FAILED=1; fi
    dict 'dictation_state_is idle' >/dev/null 2>&1 || dict "keys_report $since"
}

step 1 "a new setup records its own shortcut"
# shellcheck disable=SC2016 # expands in the VM
shot --polkit allow --monitor "triggers-record-$REL" \
    waitfor:Diagnostics "click:Past Dictations" "click:Keep a Record" \
    "$(poll "grep -q '^processing-history=true' $STORE")" key:alt+Left \
    "waitfor:Add Setup" "click:Add Setup" "popclick:Start from scratch@$BTN" "$(poll "grep -q '\"New setup\"' $STORE")" \
    "waitfor:Delete Setup" "click:$TRIGGER" "waitfor:Record Shortcut…" shot:$S/01-trigger.png \
    "popclick:Record Shortcut…" "waitfor:Press the keys to use, or Escape to cancel." shot:$S/02-recording.png \
    key:super+alt+n \
    "$(poll "grep -q -E '<(Super|Alt)><(Super|Alt)>n' $STORE")" "gone:Press the keys to use, or Escape to cancel." \
    "$(poll 'dconf dump /org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/ 2>/dev/null | grep -q ToggleSetup || xfconf-query -c xfce4-keyboard-shortcuts -lv 2>/dev/null | grep -q ToggleSetup || grep -rlq ToggleSetup $HOME/.local/share/applications')" \
    shot:$S/03-recorded.png \
    || { echo "recording the shortcut failed" >&2; FAILED=1; }
ID=$(setup_id)
assert_on "the setup has an id" "[ -n '$ID' ]"
assert_on "the keys are stored with the setup" \
    "grep -q -E '<(Super|Alt)><(Super|Alt)>n' $STORE"
assert_setup_bound "the desktop's own store binds the keys to ToggleSetup"
assert_on "the binding runs this setup" \
    "{ dconf dump /org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/ 2>/dev/null; xfconf-query -c xfce4-keyboard-shortcuts -lv 2>/dev/null; cat \$HOME/.local/share/applications/*.desktop 2>/dev/null; } | grep -q 'ToggleSetup $ID'"
evidence recorded

step 2 "pressing the keys runs that setup, not the radio's"
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
by_keys keys
stop_by_keys keys
assert_dict "its text is typed" "wait_until 10 field_is plain '$FULL'"
assert_on "the history names that setup" "$(chain_ran 'New setup')"
assert_on "the history holds its id" "tail -n1 $HISTORY | jq -e '.chain[0] == \"$ID\"'"
evidence keys

step 3 "a File output picked in the chooser is saved and types nothing"
shot --polkit allow --monitor "triggers-file-$REL" \
    waitfor:Diagnostics "waitfor:Add Setup" "click:New setup@list item" "waitfor:Delete Setup" \
    "click:Change Type into the app@toggle button" "waitfor:Save to a New File…" \
    "popclick:Save to a New File…" "sh:bash -c '$INLIB; wait_until 30 chooser_up'" \
    "sh:mkdir -p out/$S && $PSHOT out/$S/04a-chooser.png" \
    "sh:bash -c '$INLIB; chooser_save /home/ubuntu/Documents dictations.txt'" wait:1 \
    "sh:$PSHOT out/$S/04b-typed.png; bash -c '$INLIB; key enter'" \
    "$(poll "grep -q 'dictations.txt' $STORE")" "waitfor:Change Save to dictations.txt@toggle button" shot:$S/05-file-set.png \
    || { echo "choosing the file output failed" >&2; FAILED=1; dict "$PSHOT out/$S/04c-failed.png; kwin_windows | tr '\\n' '|'" || true; }
# shellcheck disable=SC2016 # expands in the VM
assert_on "the picked file exists" "test -f $SAVED"
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
by_keys file
stop_by_keys file
assert_on "the text was saved" "grep -q 'quick brown fox' $SAVED"
assert_dict "nothing was typed" 'sleep 2; field_is plain ""'
assert_on "the history says it was delivered to the file" \
    "tail -n1 $HISTORY | jq -e '.delivered | any(.output == \"file:$PICKED\" and .ok)'"
evidence file

step 4 "a Read aloud output is read by the voice snap, once the microphone is closed"
if install_voices voice-en-us-ljspeech; then
    echo "PASS: myna-piper and an English voice are installed"
else
    echo "FAIL: myna-piper and an English voice are installed"; FAILED=1
fi
assert_soon "the daemon is idle again" '. myna-shot/dictation-lib.sh; dictation_state_is idle'
SINCE=$(on 'date "+%F %T"')
shot --polkit allow --monitor "triggers-speak-$REL" \
    waitfor:Diagnostics "waitfor:Add Setup" "click:New setup@list item" "waitfor:Delete Setup" \
    "click:Change Save to dictations.txt@toggle button" "waitfor:Read aloud, Spoken out loud" \
    "popclick:Read aloud, Spoken out loud" "waitfor:Change Read aloud@toggle button" shot:$S/06-speak.png \
    || { echo "choosing read aloud failed" >&2; FAILED=1; }
assert_dict "the field is cleared" 'field_clear'
by_keys speak
assert_on "nothing was spoken while the microphone was open" "! $(voice_read en_US-ljspeech-medium)"
stop_by_keys speak
assert_soon "the voice read the text" "$(voice_read en_US-ljspeech-medium)"
assert_soon "it plays on Myna's own stream" "$STREAM"
assert_dict "nothing was typed" 'field_is plain ""'
assert_on "the history says it was spoken" \
    "tail -n1 $HISTORY | jq -e '.delivered | any(.output == \"speak\" and .ok)'"
evidence speak
suite_status
