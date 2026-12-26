#!/usr/bin/env bash
# snapshot: rig
# shard: 11
# requires: E2E_TEXT_SNAP
# Past Dictations, and the text a real dictation types, through the real
# daemon, the tree's Parakeet and the tree's myna-text, with speech
# (a recorded voice for the first clip, espeak-ng slow and low for the
# others) played through the virtual microphone. The setup is Clean and tidy: Tidy up speech, Numbers
# as digits and Spoken punctuation.
#
#   1. Keep a Record off: a dictation writes no history.jsonl and no
#      history-audio/
#   2. Keep a Record switched on from the page: a dictation adds an entry
#      naming myna-parakeet and a recording, a mode 600 WAV in a mode 700
#      history-audio/ of the length of what was said
#   3. the page lists it: the subtitle names Parakeet, the expanded entry has
#      Copy Text and Play Recording, and a step that changed nothing says
#      "No changes" and does not repeat the text
#   4. Clear removes history.jsonl and history-audio/
#   5. Keep a Record switched off: nothing new is written (what was kept stays
#      until Clear)
#   6. "a quote personalized close quote" is typed as a curly-quoted word
#   7. a long reading with breath pauses (Parakeet cuts at them), typed with
#      the setup and with none: no space before a closing mark, and no seam
#      of a cut shows as a stop before a lowercase word or a capital after a
#      lowercase one; with no steps the pieces the daemon logged as
#      committed join into exactly the text the field holds
set -uo pipefail
# Two independent halves, in different shards: the history cases (steps 1 to
# 5), and what a dictation types (steps 6 to 8, past-dictations-typing).
PAST_CASES=${PAST_CASES:-record}
has_case() { case " $PAST_CASES " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
SETTINGS='$HOME/snap/myna/common/.config/glib-2.0/settings'
STORE="$SETTINGS/keyfile"
HISTORY="$SETTINGS/history.jsonl"
AUDIO="$SETTINGS/history-audio"
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
CHECK='python3 -I myna-shot/typed-check.py'
MODELS='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation TextModels'
S=shots/past-dictations
CURLY=$'\u201cpersonali[sz]ed\u201d'
# tools/en-sentence.wav: a person saying "the quick brown fox jumps over the
# lazy dog", recorded for this (espeak-ng's voice was heard as "quick round fox").
SHORT_HEARD='quick|brown|fox|lazy|dog'
QUOTE='deliver a quote personalized close quote class'
READING=(
    'the morning train was late again, so we waited on the cold platform for nearly an hour.'
    'nobody seemed to mind very much, because the coffee at the little station was surprisingly good.'
    'when the train finally arrived, the passengers climbed aboard and found their seats by the window.'
    'the countryside slid past in long green stripes, broken now and then by a quiet village.'
    'an old woman across the aisle shared her sandwiches with a small boy who had forgotten his lunch.'
    'by the time we reached the city, the rain had stopped and the pavement was shining.'
    'it was a perfectly ordinary journey, and yet i remember every minute of it.'
    'that evening we walked home slowly, talking about nothing in particular.'
)

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        cp $HISTORY history-$1.jsonl 2>/dev/null
        ls -la $SETTINGS $AUDIO > files-$1.txt 2>&1
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# setup NAME STEPS_JSON: the one setup, typing.
setup() {
    printf '{"id":"past","name":"Clean and tidy","kind":"dictation","steps":[%s],"outputs":[{"sink":{"kind":"type"}}]}' "$1"
}
TIDY='{"task":"text.cleanup","on":true},{"task":"text.numbers","on":true},{"task":"text.punctuation","on":true}'
use() { # description steps
    assert_on "$1" "$EDIT add '$(setup "$2")' set active-dictation-graph \"'past'\""
}
# clip FILE GAP TAIL TEXT...: synthesized in the VM; its length is CLIP_SECS.
clip() {
    local file=$1; shift
    CLIP_SECS=$(on "python3 -I myna-shot/speech-clip.py myna-shot/$file $(printf '%q ' "$@")" | tail -n1)
    [ -n "$CLIP_SECS" ] || { echo "FAIL: synthesizing $file"; FAILED=1; CLIP_SECS=5; }
}
# no_lead DESCRIPTION: the field's text does not start with a space.
no_lead() { assert_on "$1: nothing before the first word" "! grep -qE '^[[:space:]]' myna-shot/out/typed.txt"; }
# dictate DESCRIPTION CLIPFILE: press, say it once, press; the pieces the
# daemon committed are in out/pieces.json, the field's text in out/typed.txt.
dictate() {
    assert_dict "$1: the field is cleared" 'field_clear'
    assert_dict "$1: the plain field is focused afresh" 'field_focus other && field_focus plain'
    local since
    since=$(on 'date +%s')
    dict dictation_toggle
    assert_dict "$1: recording" 'dictation_await_recording 30'
    dict 'sleep 1'
    assert_dict "$1: the clip played" "timeout 180 pw-cat --playback --target \$MIC_SINK myna-shot/$2"
    dict 'sleep 2'
    dict dictation_toggle
    assert_dict "$1: idle after the stop" 'wait_until 120 dictation_state_is idle'
    assert_dict "$1: something is typed" "typed() { [ -n \"\$(field_get plain)\" ]; }; wait_until 20 typed"
    # shellcheck disable=SC2016 # expands in the VM
    dict '[ -n "$(field_get plain)" ]' >/dev/null 2>&1 || dict "heard_report $since"
    dict "field_get plain > myna-shot/out/typed.txt
        journalctl --user -u snap.myna.myna.service --since @$since --no-pager -o cat | $CHECK pieces > myna-shot/out/pieces.json
        cat myna-shot/out/typed.txt"
    no_lead "$1"
}
last_typed() { printf "tail -n1 %s | jq -r .typed" "$HISTORY"; }

step 0 "the rig: the tree's Parakeet and myna-text, speech, the virtual microphone, the field app"
on 'mkdir -p myna-shot/out'
lxc file push "$E2E_TEXT_SNAP" "$VM/root/myna-text.snap"
comp=''
if [ -n "${E2E_TEXT_COMP:-}" ]; then
    lxc file push "$E2E_TEXT_COMP" "$VM/root/myna-text+model-disfluency-en.comp"
    comp=/root/myna-text+model-disfluency-en.comp
fi
assert_on "precondition: the speech backend is Parakeet" \
    'snap connections myna | grep -q "myna:backend.*myna-parakeet:provider"'
assert_on "the tree's myna-text is installed" "sudo snap install --dangerous /root/myna-text.snap $comp"
assert_on "myna-text is connected" "sudo snap connect myna:backend myna-text:provider"
assert_on "espeak-ng is installed" \
    "command -v espeak-ng || { $(apt_refresh_install espeak-ng); }"
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_on "the daemon is restarted on the new connection" \
    "systemctl --user restart snap.myna.myna.service && $LIB && wait_until 60 dictation_state_is idle"
assert_soon "the daemon lists the text steps" "$MODELS | grep -q text.punctuation && $MODELS | grep -q text.numbers"
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
assert_dict "the field app is up" 'field_start'
use "the Clean and tidy setup is in use" "$TIDY"
assert_on "precondition: nothing is recorded" "! test -e $HISTORY && ! test -e $AUDIO"
SHORT_SECS=$(on "python3 -I -c 'import wave; w = wave.open(\"myna-shot/en-sentence.wav\"); print(w.getnframes() / w.getframerate())'" | tail -n1)
[ -n "$SHORT_SECS" ] || { echo "FAIL: reading the recorded clip's length"; FAILED=1; SHORT_SECS=5; }

if has_case record; then
step 1 "Keep a Record off: nothing is written"
assert_on "precondition: the record is off" "! grep -q '^processing-history=true' $STORE"
dictate off en-sentence.wav
evidence off
assert_on "the dictation reached the field" "grep -qiE '$SHORT_HEARD' myna-shot/out/typed.txt"
assert_on "no history.jsonl" "! test -e $HISTORY"
assert_on "no history-audio/" "! test -e $AUDIO"

step 2 "Keep a Record on, from the page: the dictation and its recording are kept"
shot waitfor:Diagnostics "click:Past Dictations" "waitfor:Keep a Record" shot:$S/01-off.png \
    "click:Keep a Record" "$(poll "grep -q '^processing-history=true' $STORE")" \
    "waitfor:Nothing recorded yet" shot:$S/02-on-empty.png \
    || { echo "switching the record on failed" >&2; FAILED=1; }
dictate on en-sentence.wav
evidence on
assert_soon "an entry is recorded" "test -s $HISTORY"
assert_on "one entry" "[ \$(wc -l < $HISTORY) = 1 ]"
assert_on "the entry names the speech model myna-parakeet" "[ \"\$(tail -n1 $HISTORY | jq -r .model)\" = myna-parakeet ]"
assert_on "the entry typed what the field holds" "[ \"\$($(last_typed))\" = \"\$(cat myna-shot/out/typed.txt)\" ]"
assert_on "the entry heard the words said" "tail -n1 $HISTORY | jq -r .heard | grep -qiE '$SHORT_HEARD'"
assert_on "the entry went through the three steps" \
    "[ \"\$(tail -n1 $HISTORY | jq -r '[.steps[].task] | join(\" \")')\" = 'text.cleanup text.numbers text.punctuation' ]"
assert_on "the entry names a WAV in history-audio/" \
    "tail -n1 $HISTORY | jq -er .audio | grep -qE '^[0-9]+(-[0-9]+)?\\.wav\$' && test -f $AUDIO/\$(tail -n1 $HISTORY | jq -r .audio)"
assert_on "history.jsonl is mode 600" "[ \"\$(stat -c %a $HISTORY)\" = 600 ]"
assert_on "history-audio/ is mode 700" "[ \"\$(stat -c %a $AUDIO)\" = 700 ]"
assert_on "the recording is mode 600" "[ \"\$(stat -c %a $AUDIO/\$(tail -n1 $HISTORY | jq -r .audio))\" = 600 ]"
assert_on "the recording is a WAV of about the length of what was said ($SHORT_SECS s)" \
    "python3 -I -c '
import sys, wave
w = wave.open(sys.argv[1])
secs = w.getnframes() / w.getframerate()
print(secs)
sys.exit(0 if $SHORT_SECS * 0.9 <= secs <= $SHORT_SECS + 25 else 1)' $AUDIO/\$(tail -n1 $HISTORY | jq -r .audio)"
assert_on "the recording is not silence" \
    "python3 -I -c '
import array, sys, wave
w = wave.open(sys.argv[1])
a = array.array(\"h\"); a.frombytes(w.readframes(w.getnframes()))
sys.exit(0 if max(map(abs, a)) > 1000 else 1)' $AUDIO/\$(tail -n1 $HISTORY | jq -r .audio)"

step 3 "the page lists it: model, Copy Text, Play Recording, steps that changed nothing"
# The entry is titled with what was typed, misheard words and all.
ENTRY=$(on "tail -n1 $HISTORY | jq -r .typed | cut -d' ' -f1-3")
DUMP=$(shot waitfor:Diagnostics "click:Past Dictations" "click:$ENTRY" "waitfor:Copy Text" "waitfor:Play Recording" \
    shot:$S/03-entry.png dump 2>&1)
printf '%s\n' "$DUMP" | lxc exec "$VM" --user 1000 -- sh -c 'cat > /home/ubuntu/myna-shot/out/past-dump.txt'
# Not through a pipe: grep -q closes it at the first match, and under
# pipefail the writer's SIGPIPE then fails a check that matched.
dumped() { grep -qE "$1" <<<"$DUMP"; }
check() { # description regex
    if dumped "$2"; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
check "the entry's subtitle names Parakeet" "Parakeet"
check "the expanded entry has Copy Text" "\\[[a-z ]*button\\] 'Copy Text'"
check "the expanded entry has Play Recording" "\\[[a-z ]*button\\] 'Play Recording'"
check "the expanded entry has Copy Path" "\\[[a-z ]*button\\] 'Copy Path'"
check "the Text block is there" "\\[label\\] 'Text'"
check "the steps are listed" "Tidy up speech"
FACTS=$(on "$CHECK history $HISTORY")
echo "history facts: $FACTS"
UNCHANGED=${FACTS#unchanged=}; UNCHANGED=${UNCHANGED%% *}
TEXT_SAME=${FACTS##*=}
NOCHANGES=$(printf '%s\n' "$DUMP" | grep -cE "\\[label\\] 'No changes'")
if [ "$NOCHANGES" = "$((UNCHANGED + TEXT_SAME))" ] && [ "$UNCHANGED" -ge 1 ]; then
    echo "PASS: \"No changes\" shows once for each step that changed nothing ($UNCHANGED) and the Text block when it is the same ($TEXT_SAME)"
else
    echo "FAIL: \"No changes\" shows $NOCHANGES times, expected $((UNCHANGED + TEXT_SAME)) (unchanged steps: $UNCHANGED)"; FAILED=1
fi
TYPED=$(on "$(last_typed)")
REPEATS=$(printf '%s\n' "$DUMP" | grep -cF "[label] '$TYPED'")
# The header (one label) and the Text block's body (one more); a step that
# changed nothing shows no body, so it never adds a third.
if [ "$REPEATS" -le 2 ] && [ "$REPEATS" -ge 1 ]; then
    echo "PASS: the text is shown in the header and the Text block only ($REPEATS times)"
else
    echo "FAIL: the typed text is a label $REPEATS times (expected the header and the Text block)"; FAILED=1
fi

step 4 "Clear removes the record and the recordings"
shot waitfor:Diagnostics "click:Past Dictations" "click:Clear@$BTN" \
    "waitfor:Nothing recorded yet" shot:$S/04-cleared.png \
    || { echo "clearing failed" >&2; FAILED=1; }
assert_on "history.jsonl is gone" "! test -e $HISTORY"
assert_on "history-audio/ is gone" "! test -e $AUDIO"

step 5 "Keep a Record switched off: kept entries stay until Clear, and nothing new is written"
dictate again en-sentence.wav
assert_soon "the new dictation is kept, with its recording" "test -s $HISTORY && ls $AUDIO | grep -q wav"
BEFORE=$(on "wc -l < $HISTORY; ls $AUDIO | wc -l" | tr '\n' ' ')
shot waitfor:Diagnostics "click:Past Dictations" "click:Keep a Record" \
    "$(poll "! grep -q '^processing-history=true' $STORE")" "click:Back" "waitfor:Not kept" shot:$S/05-off.png \
    || { echo "switching the record off failed" >&2; FAILED=1; }
dictate stopped en-sentence.wav
AFTER=$(on "wc -l < $HISTORY; ls $AUDIO | wc -l" | tr '\n' ' ')
if [ "$BEFORE" = "$AFTER" ]; then echo "PASS: nothing new is written while the record is off ($AFTER)"; else echo "FAIL: the record grew while off: $BEFORE -> $AFTER"; FAILED=1; fi
evidence forgotten
assert_on "the record is on again for the cases below" "$EDIT set processing-history true"
fi

has_case record || assert_on "the record is on for the cases below" "$EDIT set processing-history true"
# The first clip a cold Parakeet hears came out as other words in run 51661386781:
# the history half plays two before these.
has_case record || dictate warm-up en-sentence.wav

if has_case typing; then
step 6 "a spoken quote pair is typed as curly quotes"
clip quote.wav 0.5 1.5 "$QUOTE"
dictate quote quote.wav
evidence quote
assert_on "the field holds a curly-quoted personalized" "grep -qE '$CURLY' myna-shot/out/typed.txt"
assert_on "the spoken words quote and close quote are gone" "! grep -qiE 'quote' myna-shot/out/typed.txt"
assert_on "no straight quote either" "! grep -q '\"' myna-shot/out/typed.txt"
assert_on "no space before the final stop" "! grep -qE '\\s[.?!]' myna-shot/out/typed.txt"
assert_on "the record says the same" "$(last_typed) | grep -qE '$CURLY'"

step 6b "a stuttered opening so and a doubled count are dropped"
STUTTER='so so yeah, that looks good. i have like two two or so things. the weather was fine and we all went home early.'
use "the setup with Clean and tidy only is in use" '{"task":"text.cleanup","on":true}'
clip stutter.wav 0.5 1.5 "$STUTTER"
dictate stutter stutter.wav
evidence stutter
assert_on "something was typed that is not just a stutter" "grep -qiE 'looks good|things' myna-shot/out/typed.txt"
assert_on "no doubled so and no doubled two in the field" \
    "! grep -qiE '\\b(so so|two two)\\b' myna-shot/out/typed.txt"
echo "note: the model heard: $(on "tail -n1 $HISTORY | jq -r .heard" 2>/dev/null)"
use "the Clean and tidy setup is in use" "$TIDY"

step 7 "a long reading with breath pauses: no seam of a pause cut shows"
clip reading.wav 0.9 2.5 "${READING[@]}"
echo "the reading is $CLIP_SECS s"
assert_on "the reading is long enough for pause cuts" "python3 -I -c 'import sys; sys.exit(0 if $CLIP_SECS > 20 else 1)'"
dictate tidy reading.wav
evidence tidy
assert_on "the text is long (the whole reading was heard)" "[ \$(wc -w < myna-shot/out/typed.txt) -ge 60 ]"
assert_on "Clean and tidy: no seam, no space before a mark" "$CHECK seams myna-shot/out/typed.txt"
assert_on "the daemon committed more than one piece (Parakeet cut at pauses)" \
    "[ \$(jq length myna-shot/out/pieces.json) -ge 2 ]"
assert_on "the record typed what the field holds" "[ \"\$($(last_typed))\" = \"\$(cat myna-shot/out/typed.txt)\" ]"
cp_seam() { dict "cp myna-shot/out/pieces.json myna-shot/out/pieces-$1.json; cp myna-shot/out/typed.txt myna-shot/out/typed-$1.txt"; }
cp_seam tidy
use "the setup with no steps is in use" ''
dictate bare reading.wav
evidence bare
cp_seam bare
assert_on "no steps: no seam, no space before a mark" "$CHECK seams myna-shot/out/typed.txt"
assert_on "no steps: more than one piece was committed" "[ \$(jq length myna-shot/out/pieces.json) -ge 2 ]"
assert_on "no steps: the committed pieces join into exactly the text in the field" \
    "$CHECK joined myna-shot/out/pieces.json myna-shot/out/typed.txt"

step 8 "a known clip played once from silence is typed whole, with the steps and without"
REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/fixture.wav"
# What each of the clip's seven sentences holds that a speech model and the
# tidy-up reliably keep (names and small words vary), in the order said.
PARTS=(wrinkles arrange tomorrow 'meet as usual' 'get away' letters devil)
whole() { # description
    local i=0 part
    for part in "${PARTS[@]}"; do
        i=$((i + 1))
        assert_on "$1: sentence $i is typed ($part)" "grep -qi '$part' myna-shot/out/typed.txt"
    done
    assert_on "$1: the text keeps what was heard (at most one word in ten dropped)" \
        "python3 -I -c '
import json, sys
last = json.loads(open(sys.argv[1]).read().splitlines()[-1])
heard, typed = len(last[\"heard\"].split()), len(last[\"typed\"].split())
sys.exit(0 if typed >= heard * 0.9 and heard > 40 else 1)' $HISTORY"
}
use "the setup with no steps is in use" ''
dictate whole-bare fixture.wav
evidence whole-bare
whole "no steps"
use "the Clean and tidy setup is in use" "$TIDY"
dictate whole-tidy fixture.wav
evidence whole-tidy
whole "Clean and tidy"
fi
suite_status
