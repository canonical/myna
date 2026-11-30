#!/usr/bin/env bash
# snapshot: dictation
# The Processing tab end to end, from the store's text providers to the text
# field: nothing in Settings names a step, so every label and choice below
# comes from what myna-text and myna-translation declare.
#
#   1. the Text Model Providers group installs myna-text and myna-translation
#      from edge, each through one set-up (install + connect), and the daemon,
#      restarted, lists their models, installed or not, and their tasks
#   1b. a provider that came back after the daemon last asked shows as soon
#      as Settings opens, with no dictation in between (ScanTextModels)
#   2. a new chain gets Tidy up speech and Translate from the Add Step page;
#      Translate set to Français (searched for) needs a download, as Tidy up
#      speech does, and each Install puts its model in over snapd's REST as
#      the user
#   3. the chain picked from its row is the one in use, and Keep a Record is on
#   4. a share taken from the running daemon, as snapd takes every one when it
#      renumbers them (LP: #2175592), has the daemon restart by itself, and
#      the next press dictates
#   5. a dictation types French into the field, tidied and translated by the
#      models the store delivered
#   6. Past Dictations shows it, and Clear forgets it
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
FULL="The quick brown fox jumps over the lazy dog."
# What the English to French model says of FULL, in the words that matter.
FRENCH_WORDS='renard.*chien'
LIB='. myna-shot/dictation-lib.sh'
S=shots/processing
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
HISTORY='$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl'
MODELS='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation TextModels'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
MAINPID='systemctl --user show -p MainPID --value snap.myna.myna.service'
# How many provider shares the running daemon has mounted.
SHARES="awk '\$5 ~ \"/backend/provider\"' /proc/\$($MAINPID)/mountinfo | wc -l"
# slowpoll: up to 10 minutes, for a store download and a daemon restart. By
# the clock: a probe such as `snap info` takes far longer than the sleep.
# shellcheck disable=SC2016 # expands in the VM
slowpoll() { printf 'sh:end=$(($(date +%%s) + 600)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
# component_in <snap> <component>: snapd has it installed.
component_in() { printf "snap components %s | grep -q '+%s  *installed'" "$1" "$2"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        $MODELS > text-models-$1.txt 2>&1
        grep -E '^(chains|active-chain|processing-history)=' $STORE > keyfile-$1.txt 2>&1
        snap connections myna > connections-$1.txt 2>&1
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}

step 0 "the rig: the fake speech backend, a virtual microphone, the field app"
on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "precondition: the speech backend is the fake" \
    'snap connections myna | grep -q "myna:backend.*myna-fake-backend:provider"'
assert_on "precondition: no text provider is installed" \
    '! snap list myna-text && ! snap list myna-translation'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_on "the dictation language is English" "snap run myna.config set language en"

step 1 "the providers group installs both text providers"
shot --polkit allow --monitor "processing-providers-$REL" \
    waitfor:General tab:Processing waitfor:myna-text shot:$S/01-providers.png \
    "click:Install myna-text" \
    "$(slowpoll "snap connections myna | grep -q 'myna:backend.*myna-text:provider' && $MODELS | grep -q text.cleanup")" \
    "click:Install myna-translation" \
    "$(slowpoll "snap connections myna | grep -q 'myna:backend.*myna-translation:provider' && $MODELS | grep -q text.translate")" \
    shot:$S/02-installed.png \
    || { echo "provider installs failed" >&2; FAILED=1; }
assert_on "myna-text is connected" "snap connections myna | grep -q 'myna:backend.*myna-text:provider'"
assert_on "myna-translation is connected" "snap connections myna | grep -q 'myna:backend.*myna-translation:provider'"
assert_on "the speech backend stays connected" \
    'snap connections myna | grep -q "myna:backend.*myna-fake-backend:provider"'
assert_on "the daemon lists a pair that is not installed, with its component" \
    "$MODELS | grep -q 'model-translate-en-fr'"
evidence providers

step 1b "a provider back after the daemon last asked shows without a dictation"
assert_on "the daemon looks while myna-text is stopped" \
    "sudo snap stop myna-text && systemctl --user restart snap.myna.myna.service && $LIB && wait_until 20 dictation_state_is idle"
assert_on "myna-text serves again, and the daemon has not asked" \
    "sudo snap start myna-text && sleep 3 && ! $MODELS | grep -q text.cleanup"
shot waitfor:General tab:Processing "$(poll "$MODELS | grep -q text.cleanup")" \
    || { echo "Settings did not have the daemon ask again" >&2; FAILED=1; }
assert_on "opening Settings had the daemon ask its providers again" "$MODELS | grep -q text.cleanup"

step 2 "a chain of Tidy up speech and Translate into Français"
shot --polkit allow --monitor "processing-chain-$REL" \
    waitfor:General tab:Processing "click:New Chain" "waitfor:Delete Chain" \
    "click:Add Step" "click:Tidy up speech" "waitfor:Delete Chain" \
    "click:Add Step" "click:Translate" \
    "$(poll "grep -qF \"('text.translate', true, {'to':\" $STORE")" \
    "click:Translate" wait:1 type:Fran wait:1 key:Down key:Return \
    "$(poll "grep -qF \"('text.translate', true, {'to': 'fr'})\" $STORE")" \
    "waitfor:Needs a download" shot:$S/03-needs.png \
    "click:Install Translate" \
    "$(slowpoll "$(component_in myna-translation model-translate-en-fr)")" \
    "enabled:Install Tidy up speech" \
    "click:Install Tidy up speech" \
    "$(slowpoll "$(component_in myna-text model-disfluency-en)")" \
    "gone:Needs a download" shot:$S/04-ready.png \
    || { echo "chain editing failed" >&2; FAILED=1; }
assert_on "the chain holds Tidy up speech" "grep -qF \"('text.cleanup', true\" $STORE"
assert_on "Translate is set to French" "grep -qF \"('text.translate', true, {'to': 'fr'})\" $STORE"
assert_on "the en-fr pair is installed" "$(component_in myna-translation model-translate-en-fr)"
assert_on "the tagger is installed" "$(component_in myna-text model-disfluency-en)"
evidence chain

step 3 "the chain is picked and the record kept"
shot waitfor:General tab:Processing "click:New chain" \
    "$(poll "grep -q \"^active-chain='[0-9a-f-]\\{36\\}'\" $STORE")" \
    "click:Past Dictations" "click:Keep a Record" \
    "$(poll "grep -q '^processing-history=true' $STORE")" \
    || { echo "picking the chain failed" >&2; FAILED=1; }
assert_on "a chain is in use" "grep -q \"^active-chain='[0-9a-f-]\\{36\\}'\" $STORE"

# Disconnecting a share always takes at least that one from the running
# daemon; a component install does the same, but only some of the time.
step 4 "a share taken from the daemon costs no press"
daemon_pid=$(on "$MAINPID")
assert_on "precondition: the daemon mounts all three shares" "[ \$($SHARES) = 3 ]"
assert_on "myna-text is disconnected" "sudo snap disconnect myna:backend myna-text:provider"
assert_soon "the daemon restarted by itself, with no press" \
    "p=\$($MAINPID); [ \$p != 0 ] && [ \$p != $daemon_pid ] && $LIB && dictation_state_is idle"
assert_on "the new daemon mounts the two shares left" "[ \$($SHARES) = 2 ]"
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
dict dictation_toggle
# Still recording a moment later: a press that finds no model ends at once.
assert_dict "the first press records" \
    'wait_until 10 dictation_state_is recording && sleep 2 && dictation_state_is recording'
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'
assert_dict "the dictation is typed, translated still" \
    "french() { field_get plain | grep -qi '$FRENCH_WORDS'; }; wait_until 10 french"
# A new connection reaches only a daemon started after it: restart it, as
# Settings does after a set-up.
assert_on "myna-text is connected again and the daemon restarted on it" \
    "sudo snap connect myna:backend myna-text:provider && systemctl --user restart snap.myna.myna.service && $LIB && wait_until 20 dictation_state_is idle"
assert_soon "the daemon lists myna-text again" "$MODELS | grep -q text.cleanup"
evidence unmounted

step 5 "a dictation types French"
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
dict dictation_toggle
assert_dict "recording" 'wait_until 10 dictation_state_is recording'
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'
assert_dict "French is in the field" "french() { field_get plain | grep -qi '$FRENCH_WORDS'; }; wait_until 10 french"
assert_dict "the English never landed" "! field_is plain '$FULL'"
evidence dictated

step 6 "Past Dictations shows it, and Clear forgets it"
assert_on "the record has the dictation" "grep -q 'renard' $HISTORY"
shot waitfor:General tab:Processing "click:Past Dictations" "waitfor:Keep a Record" \
    shot:$S/05-past.png "click:Clear" "waitfor:Nothing recorded yet" shot:$S/06-cleared.png \
    || { echo "past dictations failed" >&2; FAILED=1; }
assert_on "the record is gone" "! test -s $HISTORY"
suite_status
