#!/usr/bin/env bash
# snapshot: dictation
# shard: 28
# Setups (Dictation list and single editor) end to end, from the store's
# text snaps to the text field.
#
#   1. a new setup's Add Step page lists every step, those that would change
#      English with an Install; installing a step there
#      installs its add-on through one set-up (install + connect), and the
#      daemon, restarted, lists its models and tasks; the other installs
#      from the Plugins row, which lists it as available
#   1b. a provider that came back after the daemon last asked shows as soon
#      as Settings opens, with no dictation in between (ScanTextModels)
#   2. the setup gets Tidy up speech, Numbers as digits and Translate;
#      Translate set to Français (searched for) needs a download, as Tidy up
#      speech does, and each Install puts its model in over snapd's REST as
#      the user
#   3. Keep a Record is switched on from the Past Dictations page, and the
#      setup picked from its radio row is the one in use
#   4. a share taken from the running daemon (disconnect) costs no press
#   5. a dictation types French into the field, through every step
#   6. Past Dictations shows it to copy, and Clear forgets it
#   7. Plugins removes the French model, naming the
#      setup first
#   8. Plugins removes a whole add-on, snap and models (no setup runs
#      its steps any more, so there is nothing to confirm), and the daemon
#      still lists the others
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
# The stored steps: graphs is compact JSON in the keyfile, and a node writes
# its params, if it has any, before "on".
CLEANUP='"spec":"text.cleanup",\("params":{[^}]*},\)\?"on":true'
NUMBERS='"spec":"text.numbers",\("params":{[^}]*},\)\?"on":true'
TRANSLATE='"spec":"text.translate","params":{"to":'
TRANSLATE_FR="${TRANSLATE}\"fr\"},\"on\":true"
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
# An install's component is in snapd before Settings is done with it: its
# follow-up restarts the daemon, and until then Settings is busy and drops
# a second Install press without a word (the tagger was never asked for on
# xubuntu noble, run 49375987508). settled: the daemon has restarted since
# the pid in PIDFILE was taken (or 30 s passed), and Settings had a moment.
PIDFILE=/tmp/processing-daemon.pid
# shellcheck disable=SC2016 # expands in the VM
settled() { printf 'sh:end=$(($(date +%%s) + 30)); while [ $(date +%%s) -lt $end ]; do [ "$(%s)" != "$(cat %s)" ] && break; sleep 1; done; sleep 3; true' "$MAINPID" "$PIDFILE"; }
# component_in <snap> <component>: snapd has it installed.
component_in() { printf "snap components %s | grep -q '+%s  *installed'" "$1" "$2"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        $MODELS > text-models-$1.txt 2>&1
        grep -E '^(graphs|active-dictation-graph|processing-history)=' $STORE > keyfile-$1.txt 2>&1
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

step 1 "Add Step offers what would change English, and installs its add-on"
# installed <snap> <task>: connected, and the daemon lists the task.
installed() { printf "snap connections myna | grep -q 'myna:backend.*%s:provider' && %s | grep -q %s" "$1" "$MODELS" "$2"; }
shot --polkit allow --monitor "processing-providers-$REL" \
    waitfor:Diagnostics "waitfor:Add Setup" shot:$S/01-tab.png "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" \
    "click:Add Step" "waitfor:Install Numbers as digits" "waitfor:Install Translate" \
    "waitfor:Convert Chinese characters" shot:$S/02-add-step.png \
    "click:Back" "waitfor:Delete Setup" "click:Back" "waitfor:Add Setup" \
    "click:Plugins@list item" "waitfor:Install Writing Tools" shot:$S/02b-available.png \
    "click:Install Translation" "$(slowpoll "$(installed myna-translation text.translate)")" \
    "gone:Install Translation" "waitfor:Remove Translation" "click:Back" \
    "waitfor:Add Setup" "click:New setup@list item" "waitfor:Delete Setup" "click:Add Step" \
    "waitfor:Install Numbers as digits" "gone:Install Translate" "enabled:Install Numbers as digits" \
    "click:Install Numbers as digits" "$(slowpoll "$(installed myna-text text.numbers)")" \
    "gone:Install Numbers as digits" shot:$S/03-add-installed.png \
    || { echo "add-on installs failed" >&2; FAILED=1; }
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
shot waitfor:Diagnostics "$(poll "$MODELS | grep -q text.cleanup")" \
    || { echo "Settings did not have the daemon ask again" >&2; FAILED=1; }
assert_on "opening Settings had the daemon ask its providers again" "$MODELS | grep -q text.cleanup"

step 2 "a setup of Tidy up speech, Numbers as digits and Translate into Français"
# The setup step 1 left empty: its editor opens Add Step. The language
# is picked on its value: the row's centre is its Install button whenever
# the pair shown needs a download (latest/edge/main bundles none).
shot --polkit allow --monitor "processing-setup-$REL" \
    waitfor:Diagnostics "waitfor:Add Setup" "click:New setup@list item" "waitfor:Delete Setup" "click:Add Step" \
    "click:Tidy up speech" "waitfor:Delete Setup" \
    "click:Add Step" "click:Numbers as digits" "waitfor:Delete Setup" \
    "click:Add Step" "click:Translate" \
    "$(poll "grep -qF '$TRANSLATE' $STORE")" \
    "click:Español" wait:1 type:Fran wait:1 key:Down key:Return \
    "$(poll "grep -qF '$TRANSLATE_FR' $STORE")" \
    "waitfor:Needs a download" shot:$S/04-needs.png \
    "sh:$MAINPID > $PIDFILE; true" \
    "click:Install Translate" \
    "$(slowpoll "$(component_in myna-translation model-translate-en-fr)")" \
    "$(settled)" \
    "enabled:Install Tidy up speech" shot:$S/04b-translate-installed.png \
    "click:Install Tidy up speech" \
    "$(slowpoll "$(component_in myna-text model-disfluency-en)")" \
    "gone:Needs a download" shot:$S/05-ready.png \
    || { echo "setup editing failed" >&2; FAILED=1; }
assert_on "the setup holds Tidy up speech" "grep -q '$CLEANUP' $STORE"
assert_on "the setup holds Numbers as digits" "grep -q '$NUMBERS' $STORE"
assert_on "Translate is set to French" "grep -qF '$TRANSLATE_FR' $STORE"
assert_on "the en-fr pair is installed" "$(component_in myna-translation model-translate-en-fr)"
assert_on "the tagger is installed" "$(component_in myna-text model-disfluency-en)"
evidence setup

step 3 "the setup is picked and the record kept"
shot waitfor:Diagnostics "click:Past Dictations" "click:Keep a Record" \
    "$(poll "grep -q '^processing-history=true' $STORE")" \
    "click:Back" "waitfor:Past Dictations" "click:Use New setup" \
    "$(poll "grep -q \"^active-dictation-graph='[0-9a-f-]\\{36\\}'\" $STORE")" \
    || { echo "picking the setup failed" >&2; FAILED=1; }
assert_on "a setup is in use" "grep -q \"^active-dictation-graph='[0-9a-f-]\\{36\\}'\" $STORE"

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

step 6 "Past Dictations lists it to copy, and Clear forgets it"
assert_on "the record has the dictation" "grep -q 'renard' $HISTORY"
assert_on "the dictation went through Numbers as digits" "grep -q 'myna-numbers-en' $HISTORY"
shot waitfor:Diagnostics "click:Past Dictations" "click:renard" "waitfor:Copy Text" "activate:Copy Text" "waitfor:Copied" \
    shot:$S/06-past.png "activate:Clear" "waitfor:Nothing recorded yet" shot:$S/07-cleared.png \
    || { echo "past dictations failed" >&2; FAILED=1; }
assert_on "the record is gone" "! test -s $HISTORY"

step 7 "Plugins removes the French model, naming the setup"
shot --polkit allow --monitor "processing-remove-$REL" \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" settle:1 shot:$S/08a-manage-open.png \
    "waitfor:Remove English → Français" shot:$S/08-manage.png \
    "activate:Remove English → Français" "waitfor:Used by New setup" shot:$S/09-confirm.png \
    "click:Remove#last@$BTN" \
    "$(slowpoll "! $(component_in myna-translation model-translate-en-fr)")" \
    "gone:Remove English → Français" shot:$S/10-removed.png \
    || { echo "removing a model failed" >&2; FAILED=1; }
assert_on "the French model is gone" "! $(component_in myna-translation model-translate-en-fr)"
assert_on "the translation add-on stays" "snap list myna-translation"
assert_soon "the daemon still has its providers" "$MODELS | grep -q text.numbers"
# Plugins offers Remove only for an add-on snapd shows installed and connected.
assert_soon "the translation add-on is still connected" \
    "snap connections myna | grep -q 'myna:backend.*myna-translation:provider'"

step 8 "Plugins removes a whole add-on"
shot --polkit allow --monitor "processing-addon-$REL" \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" \
    "waitfor:Remove Translation" shot:$S/11-addon.png \
    "activate:Remove Translation" \
    "$(slowpoll "! snap list myna-translation")" \
    "gone:Remove Translation" "waitfor:Install Translation" shot:$S/13-addon-removed.png \
    || { echo "removing an add-on failed" >&2; FAILED=1; }
assert_on "the translation add-on is gone, snap and models" "! snap list myna-translation"
assert_on "myna-text stays" "snap list myna-text"
assert_on "the speech backend stays connected" \
    'snap connections myna | grep -q "myna:backend.*myna-fake-backend:provider"'
assert_soon "the daemon lists myna-text still and no translation" \
    "$MODELS | grep -q text.numbers && ! $MODELS | grep -q text.translate"
evidence removed
suite_status
