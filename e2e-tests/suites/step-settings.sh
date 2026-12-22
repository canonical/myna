#!/usr/bin/env bash
# snapshot: dictation
# shard: 1
# requires: E2E_TEXT_SNAP E2E_TEXT_COMP
# A step's settings, stored with a setup, reach the confined myna-text
# provider through the daemon and change what is typed.
#
# The rig is the tree's myna-text (E2E_TEXT_SNAP, with its tagger component
# in E2E_TEXT_COMP) and the tree's fake speech backend (E2E_FAKE_SNAP), which
# says the same words whatever the audio. One setup holds Spoken punctuation
# and Tidy up speech; each dictation changes one setting:
#
#   1. no settings: the commands in the words are typed as said
#   2. Spoken punctuation `groups` with the sentence group: "comma" types ","
#   3. Spoken punctuation `table.en`: a row of the user's own types its text
#      under English, and a French row (`table.fr`) does not apply to it
#   4. Tidy up speech `remove` with the row "Yeah.": it is gone
#   5. a setting taken away again: the words come back as said
#   6. the same two settings changed in Settings itself, by its switch and
#      its Add Phrase row, reach the provider the same way
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
HISTORY='$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
MODELS='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation TextModels'
SAID='Hello, comma, there, smiley, thanks. Yeah.'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        grep -E '^graphs=' $STORE > keyfile-$1.txt 2>&1
        cp $HISTORY history-$1.jsonl 2>/dev/null
        snap connections myna > connections.txt 2>&1
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# setup PARAMS_PUNCTUATION PARAMS_CLEANUP: the one setup, with those params.
setup() {
    printf '{"id":"step-proof","name":"Step proof","kind":"dictation","steps":[{"task":"text.punctuation","on":true,"params":%s},{"task":"text.cleanup","on":true,"params":%s}],"outputs":[{"sink":{"kind":"type"}}]}' "$1" "$2"
}
apply() { # description punctuation-params cleanup-params
    assert_on "$1: the setup is stored" "$EDIT add '$(setup "$2" "$3")' set active-dictation-graph \"'step-proof'\""
}
dictate() { # description
    assert_dict "$1: the field is cleared" 'field_clear'
    assert_dict "$1: the plain field is focused afresh" 'field_focus other && field_focus plain'
    assert_dict "$1: idle before the start" 'wait_until 30 dictation_state_is idle'
    assert_dict "$1: recording" 'dictation_start 10'
    sleep 2
    assert_dict "$1: still recording at the stop" 'dictation_stop'
    assert_dict "$1: idle after the stop" 'dictation_idle 60'
}
typed() { printf "tail -n1 %s | jq -r .typed" "$HISTORY"; }
# typed_is DESCRIPTION REGEX: the dictation ended with typed text matching.
typed_is() { assert_on "$1" "$(typed) | grep -qE '$2'"; }
typed_not() { assert_on "$1" "! $(typed) | grep -qiE '$2'"; }

step 0 "the rig: the tree's myna-text and fake backend, a virtual microphone, the field app"
on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
lxc file push "$E2E_TEXT_SNAP" "$VM/root/myna-text.snap"
lxc file push "$E2E_TEXT_COMP" "$VM/root/myna-text+model-disfluency-en.comp"
if [ -n "${E2E_FAKE_SNAP:-}" ]; then
    lxc file push "$E2E_FAKE_SNAP" "$VM/root/myna-fake-backend.snap"
    assert_on "the tree's fake backend is installed" "sudo snap install --dangerous /root/myna-fake-backend.snap"
fi
assert_on "precondition: no text provider is installed" '! snap list myna-text'
assert_on "the tree's myna-text and its tagger are installed" \
    "sudo snap install --dangerous /root/myna-text.snap /root/myna-text+model-disfluency-en.comp"
assert_on "myna-text is connected" "sudo snap connect myna:backend myna-text:provider"
assert_on "the fake backend says the words under test" \
    "sudo snap set myna-fake-backend transcript='$SAID'"
assert_on "precondition: the speech backend is the fake" \
    'snap connections myna | grep -q "myna:backend.*myna-fake-backend:provider"'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_on "the dictation language is English" "snap run myna.config set language en"
# A connection reaches only a daemon started after it.
assert_on "the daemon is restarted on the new connections" \
    "systemctl --user restart snap.myna.myna.service && $LIB && wait_until 30 dictation_state_is idle"
assert_soon "the daemon lists the punctuation and cleanup steps" \
    "$MODELS | grep -q text.punctuation && $MODELS | grep -q text.cleanup"
assert_on "the history is kept" "$EDIT set processing-history true"

step 1 "no settings: the words are typed as said"
apply "plain" '{}' '{}'
dictate plain
typed_is "plain: the spoken comma stays a word" 'comma'
typed_is "plain: the table's word stays" 'smiley'
typed_is "plain: Yeah. stays" 'Yeah\.'
evidence plain

step 2 "groups: the sentence group types the comma"
apply "groups" '{"groups":"layout quotes brackets marks sentence"}' '{}'
dictate groups
typed_not "groups: the word comma is gone" 'comma'
typed_is "groups: a comma stands in its place" 'Hello, there'
typed_is "groups: Yeah. stays" 'Yeah\.'
evidence groups

step 2b "KNOWN: tagger v1 deletes a word that was said on purpose"
# "world, smiley," reads to the retrained tagger (1a0a5256b) as a repair, so
# "world" is dropped from what was said. The step stays until the tagger keeps
# it; the day it does, it fails to say that the sentence above can go back.
assert_on "the fake backend says the sentence the tagger damages" \
    "sudo snap set myna-fake-backend transcript='Hello, comma, world, smiley, thanks. Yeah.'"
dictate known
if dict "$(typed) | grep -q 'Hello, world'" >/dev/null 2>&1; then
    echo "FAIL: the tagger keeps 'world' now: drop this step and swap 'there' back for 'world' in SAID"; FAILED=1
else
    echo "KNOWN: the tagger deletes 'world' from 'Hello, world, smiley,' (tagger v1)"
fi
evidence known
assert_on "the fake backend says the words under test again" \
    "sudo snap set myna-fake-backend transcript='$SAID'"

step 3 "table: a row of the user's own types its text"
apply "table" '{"groups":"layout quotes brackets marks sentence","table.en":"smiley = :)","table.fr":"comma = XX"}' '{}'
dictate table
typed_not "table: the word smiley is gone" 'smiley'
typed_is "table: the row's text is typed" ':\)'
typed_not "table: the word comma is still a command" 'comma'
typed_is "table: the French row did not change the English comma" 'Hello, there'
typed_not "table: the French row's text is not typed" 'XX'
evidence table

step 3b "a table kept for no language is not read"
apply "plain table" '{"groups":"layout quotes brackets marks sentence","table":"smiley = :)"}' '{}'
dictate plaintable
typed_is "plain table: the word smiley stays" 'smiley'
evidence plaintable

step 4 "remove: Yeah. at the end of the text is scratched"
apply "remove" '{}' '{"remove":"Yeah. = end"}'
dictate remove
typed_not "remove: Yeah. is gone" 'yeah'
typed_is "remove: the rest is typed" 'smiley, thanks'
evidence remove

step 5 "the settings taken away: the words come back as said"
apply "reset" '{}' '{}'
dictate reset
typed_is "reset: the spoken comma is a word again" 'comma'
typed_is "reset: Yeah. is back" 'Yeah\.'
evidence reset

step 6 "Settings writes the settings: the comma switch and a phrase to remove"
apply "settings" '{}' '{}'
shot --polkit allow --monitor "step-settings-$REL" \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Step proof@list item" "waitfor:Delete Setup" \
    "click:Settings for Spoken punctuation" "waitfor:Commas and sentence ends" \
    "click:Commas and sentence ends@$SWITCH" \
    "$(poll "grep -qE 'groups\":\"layout quotes brackets marks sentence\"' $STORE")" \
    "click:Back" "click:Settings for Tidy up speech" "click:Add Phrase@list item" \
    "click:Remove@text" "type:Yeah." \
    "click:Add@$BTN" "$(poll "grep -qF '\"remove\":\"Yeah. = ' $STORE")" \
    shot:shots/step-settings/01-remove.png \
    || { echo "changing the settings failed" >&2; FAILED=1; }
assert_on "Settings stored the groups with the sentence group" \
    "grep -qE 'groups\":\"layout quotes brackets marks sentence\"' $STORE"
assert_on "Settings stored the phrase to remove" "grep -qF '\"remove\":\"Yeah. = ' $STORE"
dictate settings
typed_not "settings: the word comma is gone" 'comma'
typed_is "settings: a comma stands in its place" 'Hello, there'
typed_not "settings: Yeah. is gone" 'yeah'
typed_is "settings: the rest is typed" 'smiley, thanks'
evidence settings

step 7 "Convert Chinese characters: Simplified typed as Traditional"
SCRIPT='{"id":"script","name":"Script","kind":"dictation","steps":[{"task":"text.script","on":true,"params":{"to":"zh-Hant-TW"}}],"outputs":[{"sink":{"kind":"type"}}]}'
assert_on "the fake backend says Simplified Chinese" "sudo snap set myna-fake-backend transcript='软件'"
assert_on "the dictation language is Chinese" "snap run myna.config set language zh"
assert_on "a setup of Convert Chinese characters is in use" "$EDIT add '$SCRIPT' set active-dictation-graph \"'script'\""
dictate script
typed_is "script: the Traditional characters are typed" '軟體'
typed_not "script: the Simplified ones are not" '软件'
evidence script
assert_on "the dictation language is English again" "snap run myna.config set language en"
suite_status
