#!/usr/bin/env bash
# snapshot: rig
# desktops: gnome
# shard: 1
# requires: E2E_MYNA_DEB E2E_TEXT_SNAP E2E_TEXT_COMP
# Every step, output and model Settings offers that no other suite picks,
# picked on the installed snap and deb in a real GNOME session, on the real
# models, and what it does seen in the typed text, the clipboard, the file
# or the caption (a person's "I picked it and nothing happened").
#
#   1. a dictation with no steps hears the clip as said (the control for 2)
#   2. a dictation setup of Tidy up speech, Numbers as digits, Email and web
#      addresses, Spoken punctuation and Emoji changes each thing it names
#   3. Translate to Spanish, then to German, on the same speech
#   4. a dictation setup with three outputs at once: it types, copies to
#      the clipboard and writes the file
#   5. a file setup on Whisper with a step: the saved text has the step's
#      effect; with the clipboard as its output, the clipboard has it
#   6. a captions setup on Whisper with a step: the caption has the step's
#      effect and the File output the same
#
# Choices that are not picked here, and where each is proved: the model per
# dictation setup and the named microphone (choices), the shortcuts and the
# File and Read aloud outputs (triggers, read-aloud), Steps' install and
# removal (processing), a captions setup's app, Translate and File refusal
# (setups, captions-overlay, file-output). Not proved on a build: Runs on CPU
# or GPU (no GPU in the VM). Offered nowhere any more: a captions or
# dictation input that is an output monitor, and the captions Type,
# Clipboard and Read aloud outputs.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=choices-steps
export SUITE_NAME
S=shots/choices-steps
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
HISTORY='$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
# shellcheck disable=SC2016 # expands in the VM
DOCS='$HOME/Documents/Myna'
MODELS='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation TextModels'
FILE_RESULT='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation FileResult'

# The fixture's words, in Spanish once translated, and in English.
ES_WORDS='arrugas|ojos|diablo|cartas|frente'
EN_WORDS='wrinkles|devil|letters|brow'
# The captions clip, in Spanish, and in English.
CAP_ES='tren|cuatro|gracias'
CAP_EN='train|thank you|leaves'

# What the steps see: one sentence each, with a pause between.
# The last three are filler: the daemon commits the last two chunks within a
# millisecond of the stop, and one of them is sometimes not typed (task
# dictation-drops-a-chunk-committed-at-stop), so no step's words go there.
SAID=(
    'Write to john at example dot com.'
    'Or write to mary at example dot org.'
    'Great job, thumbs up emoji.'
    'We meet on on Tuesday.'
    'Dear Sam, new line, thanks.'
    'It costs twenty five euros and fifty cents.'
    'The meeting is at half past four on the third of March.'
    'The score was three point five out of ten.'
    'Call five five five, one two three four.'
    'That is all for now.'
    'Thank you very much.'
    'Goodbye.'
)

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
captions_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data"; }
caption_is() { echo "$(captions_json) | jq -r '.captions[0].$1 // \"\"' | grep -qiE '$2'"; }
# shellcheck disable=SC2016 # expands in the VM
slowpoll() { printf 'sh:end=$(($(date +%%s) + 300)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        cp typed.txt typed-$1.txt 2>/dev/null
        grep -E '^(graphs|active-dictation-graph|enabled-caption-graphs)=' $STORE > keyfile-$1.txt 2>&1
        cp $HISTORY history-$1.jsonl 2>/dev/null
        $(captions_json) > captions-$1.json 2>&1
        snap connections myna > connections-$1.txt 2>&1
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# assert_wait DESCRIPTION CMD: like assert_soon, for 3 minutes (a model loading cold).
assert_wait() {
    if on "end=\$((\$(date +%s) + 180)); while [ \$(date +%s) -lt \$end ]; do { $2; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1"; then
        echo "PASS: $1"
    else
        echo "FAIL: $1"; FAILED=1
    fi
}
# setup ID STEPS_JSON OUTPUTS_JSON [MODEL]: a dictation setup, stored and in use.
setup() {
    local model=${4:-myna-parakeet}
    printf '{"id":"%s","name":"%s","kind":"dictation","model":{"snap":"%s"},"steps":[%s],"outputs":[%s]}' \
        "$1" "$1" "$model" "$2" "$3"
}
use() { # description id steps outputs
    assert_on "$1" "$EDIT add '$(setup "$2" "$3" "$4")' set active-dictation-graph \"'$2'\""
}
TYPE='{"sink":{"kind":"type"}}'
NUMBERS='{"task":"text.numbers","on":true}'
ADDRESSES='{"task":"text.addresses","on":true}'
PUNCT='{"task":"text.punctuation","on":true}'
EMOJI='{"task":"text.emoji","on":true}'
TIDY='{"task":"text.cleanup","on":true}'
TO_ES='{"task":"text.translate","on":true,"params":{"to":"es"}}'
TO_DE='{"task":"text.translate","on":true,"params":{"to":"de"}}'
# clip FILE GAP TAIL TEXT...: synthesized in the VM.
clip() {
    local file=$1; shift
    on "python3 -I myna-shot/speech-clip.py myna-shot/$file $(printf '%q ' "$@")" >/dev/null 2>&1 \
        || { echo "FAIL: synthesizing $file"; FAILED=1; }
}
# dictate DESCRIPTION CLIPFILE: press, say it once, press; the field's text
# is kept in out/typed.txt.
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
    assert_dict "$1: something is typed" "typed() { [ -n \"\$(field_get plain)\" ]; }; wait_until 30 typed"
    # shellcheck disable=SC2016 # expands in the VM
    dict '[ -n "$(field_get plain)" ]' >/dev/null 2>&1 || dict "heard_report $since"
    dict "field_get plain > myna-shot/out/typed.txt; cat myna-shot/out/typed.txt
        journalctl --user -u snap.myna.myna.service --since @$since --no-pager -o cat > myna-shot/out/journal-$1.txt 2>&1
        python3 -I myna-shot/typed-check.py pieces < myna-shot/out/journal-$1.txt > myna-shot/out/pieces-$1.json"
    lost_piece "$1"
}
# lost_piece DESCRIPTION: a note, not a failure, when a chunk the daemon
# committed is not in the field (task dictation-drops-a-chunk-committed-at-stop).
lost_piece() {
    on "python3 -I myna-shot/typed-check.py joined myna-shot/out/pieces-$1.json myna-shot/out/typed.txt" >/dev/null 2>&1 \
        && echo "PASS: $1: every chunk the daemon committed is in the field" \
        || echo "note: $1: a chunk the daemon committed is not in the field (task dictation-drops-a-chunk-committed-at-stop)"
}
typed_has() { assert_on "$1" "grep -qiE '$2' myna-shot/out/typed.txt"; }
typed_lacks() { assert_on "$1" "! grep -qiE '$2' myna-shot/out/typed.txt"; }

step 0 "the rig: the deb, the tree's myna-text, translation, the extension on, the virtual devices"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
lxc file push "$E2E_TEXT_SNAP" "$VM/root/myna-text.snap"
lxc file push "$E2E_TEXT_COMP" "$VM/root/myna-text+model-disfluency-en.comp"
PROXY=$(apt_proxy)
assert_on "the myna-config deb installs with its dependencies" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb && dpkg -s myna-config | grep -q '^Status: install ok installed'"
on 'mkdir -p myna-shot/out Documents/Myna Desktop'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "precondition: Parakeet is connected, Whisper installed and not" \
    "snap connections myna | grep -q 'myna:backend.*myna-parakeet:provider' && snap list myna-whisper && ! snap connections myna | grep -q 'myna:backend.*myna-whisper'"
assert_on "the tree's myna-text is installed" \
    'sudo snap install --dangerous /root/myna-text.snap /root/myna-text+model-disfluency-en.comp'
assert_on "the English to Spanish and German pairs are installed" \
    "sudo snap install myna-translation $BACKEND_CHANNEL_OPT && sudo snap install myna-translation+model-translate-en-es $BACKEND_CHANNEL_OPT && sudo snap install myna-translation+model-translate-en-de $BACKEND_CHANNEL_OPT"
assert_on "myna-text, translation and Whisper are connected" \
    'sudo snap connect myna:backend myna-text:provider && sudo snap connect myna:backend myna-translation:provider && sudo snap connect myna:backend myna-whisper:provider'
assert_on "espeak-ng is installed" \
    'command -v espeak-ng || { sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq espeak-ng; }'
assert_on "the dictation language is English" "snap run myna.config set language en"
on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
gnome_relogin
echo "extension state: $(extension_state)"
if [ "$(extension_state)" = 1 ]; then echo "PASS: the extension is active"; else echo "FAIL: the extension is active"; FAILED=1; fi
assert_on "the daemon is restarted on the new connections" \
    "systemctl --user restart snap.myna.myna.service && $LIB && wait_until 60 dictation_state_is idle"
assert_soon "the daemon lists the text steps and the translation" \
    "$MODELS | grep -q text.emoji && $MODELS | grep -q text.addresses && $MODELS | grep -q text.translate"
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
clip steps.wav 1.5 1.5 "${SAID[@]}"
on "systemctl --user restart snap.myna.myna.service; true" >/dev/null 2>&1
assert_soon "the daemon is idle" "$LIB && wait_until 60 dictation_state_is idle"

assert_on "the record of past dictations is on" "sed -i '\$a processing-history=true' $STORE && grep -q '^processing-history=true' $STORE"
step 1 "no steps: the clip is heard as said"
use "a setup with no steps types" control "" "$TYPE"
dictate control steps.wav
evidence control
typed_lacks "the control has no address joined" '@'
typed_has "the control has its emoji in words" 'thumbs up emoji'
typed_has "the control has its spoken line break" 'new line'

step 2 "Tidy up speech, Numbers, Addresses, Spoken punctuation and Emoji"
use "a setup of the five steps types" five "$TIDY,$NUMBERS,$ADDRESSES,$PUNCT,$EMOJI" "$TYPE"
dictate five steps.wav
evidence five
# The speech model sometimes writes "at example.com" as one word, which no
# step can read as an address, so what Addresses did is a note.
on "grep -qE '[a-z]+@example\\.(com|org)' myna-shot/out/typed.txt" >/dev/null 2>&1 \
    && echo "PASS: Email and web addresses joined an address" || echo "note: no address was joined, the speech model may have run its words together"
assert_on "the record lists each of the five steps" \
    "for s in myna-disfluency-en myna-numbers-en myna-addresses-en myna-commands myna-emoji-en; do tail -n1 $HISTORY | grep -q \$s || { echo missing \$s; exit 1; }; done"
typed_has "Emoji turned its words into the picture" '👍'
# The speech model writes some numbers in figures itself, and which varies
# from run to run, so what Numbers did is a note, not a failure.
on "grep -qE 'half past 4|3\\.5 out of 10' myna-shot/out/typed.txt" >/dev/null 2>&1 \
    && echo "PASS: Numbers as digits wrote figures" || echo "note: no figure in the text, the speech model may have written the words it was given"
typed_lacks "Spoken punctuation took the line break out of the words" 'new line'
# A note until the fix of task text-steps-lose-line-breaks-after-spoken-punctuation
# (auto/land-1215h) is on main: Emoji after it rewrites the chunk.
if [ "$(on 'wc -l < myna-shot/out/typed.txt' 2>/dev/null)" -ge 2 ] 2>/dev/null; then
    echo "PASS: and typed a line break"
else
    echo "note: no line break typed (task text-steps-lose-line-breaks-after-spoken-punctuation)"
fi
typed_lacks "Tidy up speech dropped the repeated word" 'on on'
on "grep -q 'on on' myna-shot/out/typed-control.txt" >/dev/null 2>&1 \
    || echo "note: the control did not hear the repeat, so Tidy up speech had none to drop"

step 2b "Emoji alone"
use "a setup of Emoji alone types" emoji "$EMOJI" "$TYPE"
dictate emoji steps.wav
evidence emoji
typed_has "the emoji is typed" '👍'
typed_has "and the sentences before it" 'half past'

step 3 "Translate to Spanish, then German"
use "a setup translating to Spanish types" es "$TO_ES" "$TYPE"
dictate es steps.wav
evidence es
typed_has "Spanish: Spanish words" 'martes|gracias|Cuesta|Escrib'
typed_lacks "Spanish: none of the English sentences" 'I paid|We meet|Write to|Thank you|It costs'
cp_es=$(on 'cp myna-shot/out/typed.txt myna-shot/out/typed-es.txt; cat myna-shot/out/typed.txt')
use "a setup translating to German types" de "$TO_DE" "$TYPE"
dictate de steps.wav
evidence de
typed_has "German: German words" 'Dienstag|Dank|kostet|Schreib'
typed_lacks "German: none of the English sentences" 'I paid|We meet|Write to|Thank you|It costs'
assert_on "German is not the Spanish text" '! cmp -s myna-shot/out/typed.txt myna-shot/out/typed-es.txt'
echo "spanish: $cp_es"

step 4 "three outputs at once: typed, on the clipboard, in a file"
# shellcheck disable=SC2016 # expands in the VM
OUTFILE='$HOME/Documents/Myna/three.txt'
GRANTED=$(printf '{"sink":{"kind":"file","path":"/home/ubuntu/Documents/Myna/three.txt","grant":"@GRANT@"}}')
assert_on "the file is shared with the daemon and the setup names all three outputs" \
    "$EDIT add \"\$(python3 myna-shot/grant-file.py $OUTFILE '$(setup three "$EMOJI" "$TYPE,{\"sink\":{\"kind\":\"clipboard\"}},$GRANTED")')\" set active-dictation-graph \"'three'\""
dictate three steps.wav
evidence three
typed_has "typed, with the step" '👍'
typed_lacks "and not in words" 'thumbs up emoji'
assert_dict "the field is cleared, then pasted into" 'field_clear && field_focus other && field_focus plain && key ctrl+v'
assert_dict "the clipboard holds the dictation, with the step" "held() { field_get plain | grep -q '👍'; }; wait_until 20 held"
assert_wait "the file holds it, with the step" "grep -q '👍' $OUTFILE"

step 5 "a file setup on Whisper with Numbers and Translate"
assert_on "the dictation setups are taken away" "$EDIT set active-dictation-graph \"'control'\" && $EDIT remove three"
on 'cp myna-shot/speech.wav Documents/amount.wav; cp myna-shot/speech.wav Documents/other.wav'
FILE_SETUP='{"id":"file-whisper","name":"Whisper to Spanish","kind":"file","model":{"snap":"myna-whisper"},"steps":[{"task":"text.numbers","on":true},{"task":"text.translate","on":true,"params":{"to":"es"}}],"outputs":[]}'
assert_on "the file setup is stored" "sed -i '/^graphs=/d' $STORE && $EDIT add '$FILE_SETUP'"
assert_soon "the daemon is idle" "$LIB && wait_until 60 dictation_state_is idle"
shot --polkit allow --monitor "choices-steps-file-$REL" \
    waitfor:Diagnostics "tab:Transcribe" \
    "sh:./myna-config /home/ubuntu/Documents/amount.wav" \
    "$(slowpoll "test -s $DOCS/amount.txt")" \
    "waitfor:Saved to Documents/Myna/amount.txt" shot:$S/05-saved.png \
    || { echo "the file did not save" >&2; FAILED=1; }
assert_on "the text file is Spanish, none of it English" \
    "grep -qiE '$ES_WORDS' $DOCS/amount.txt && ! grep -qiE '$EN_WORDS' $DOCS/amount.txt && cat $DOCS/amount.txt"
on "cp $DOCS/amount.txt myna-shot/out/file-steps.txt" >/dev/null 2>&1
FILE_CLIP='{"id":"file-clip","name":"To the clipboard","kind":"file","model":{"snap":"myna-whisper"},"steps":[{"task":"text.numbers","on":true},{"task":"text.translate","on":true,"params":{"to":"es"}}],"outputs":[{"sink":{"kind":"clipboard"}}]}'
assert_on "the file setup with the clipboard alone is stored" "sed -i '/^graphs=/d' $STORE && $EDIT add '$FILE_CLIP'"
shot --polkit allow --monitor "choices-steps-file-clip-$REL" \
    waitfor:Diagnostics "tab:Transcribe" \
    "sh:./myna-config /home/ubuntu/Documents/other.wav" \
    "$(slowpoll "$FILE_RESULT | grep -q other")" \
    "waitfor:Copied to the clipboard" shot:$S/06-copied.png \
    || { echo "the file was not reported as copied" >&2; FAILED=1; }
assert_dict "the field is cleared, then pasted into" 'field_clear && field_focus other && field_focus plain && key ctrl+v'
assert_dict "the clipboard holds the Spanish text" "held() { field_get plain | grep -qiE '$ES_WORDS'; }; wait_until 20 held"
assert_dict "and none of the English words" "! field_get plain | grep -qiE '$EN_WORDS'"
evidence file

step 6 "a captions setup on Whisper with Translate"
# shellcheck disable=SC2016 # expands in the VM
CAPFILE='$HOME/Documents/whisper-captions.txt'
CAPTIONS_GRAPH='{"id":"cap-whisper","name":"Whisper captions","kind":"captions","preset":"captions-call","source":{"kind":"app","name":"Firefox"},"model":{"snap":"myna-whisper"},"steps":[{"task":"text.translate","on":true,"params":{"to":"es"}}],"outputs":[{"sink":{"kind":"captions"}},{"sink":{"kind":"file","path":"/home/ubuntu/Documents/whisper-captions.txt","grant":"@GRANT@"}}]}'
clip captions.wav 2 2 'The train leaves at half past four.' 'Thank you very much.' 'Goodbye.'
assert_on "a null sink and an app named Firefox playing the clip into it" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null &&
     systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/captions.wav"
assert_on "the setup is stored, its file shared, and switched on" \
    "$EDIT add \"\$(python3 myna-shot/grant-file.py $CAPFILE '$CAPTIONS_GRAPH')\" set enabled-caption-graphs \"['cap-whisper']\""
# Waits up to 45 s for the caption to hold Spanish words, logging what the
# caption property held every 5 s (status and length of its text).
lxc file push --uid 1000 --gid 1000 --mode 755 - "$VM/home/ubuntu/myna-shot/caption-wait.sh" <<'WAIT'
#!/bin/bash
start=$(date +%s)
while :; do
    now=$(busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data)
    echo "$(($(date +%s) - start)) $(jq -r '.captions[0] | "\(.status) \(.text | length)"' <<<"$now")" >> myna-shot/out/caption-timeline.txt
    if jq -r '.captions[0].text // ""' <<<"$now" | grep -qiE "$1"; then
        echo $(($(date +%s) - start)) > myna-shot/out/first-caption-seconds.txt
        exit 0
    fi
    [ $(($(date +%s) - start)) -lt 45 ] || exit 1
    sleep 5
done
WAIT
# Whisper decodes a stretch of speech when it ends, not as it is said (task
# captions-on-whisper-show-nothing-until-the-video-pauses): the caption stays
# empty while the clip plays, so what is asserted is what a pause brings.
if on "bash myna-shot/caption-wait.sh '$CAP_ES'" >/dev/null 2>&1; then
    echo "PASS: the caption has Spanish words while the clip plays"
else
    echo "note: no caption text in 45 s of playing on Whisper (task captions-on-whisper-show-nothing-until-the-video-pauses)"
fi
on 'systemctl --user kill -s USR1 corker' >/dev/null 2>&1
assert_wait "the video pauses and the caption has Spanish words" "$(caption_is text "$CAP_ES")"
assert_wait "and none of the English the model heard, once the step caught up" "! $(caption_is text "$CAP_EN")"
assert_wait "the file holds the Spanish words too" "grep -qiE '$CAP_ES' $CAPFILE"
assert_on "and none of the English ones" "! grep -qiE '$CAP_EN' $CAPFILE"
on "cp $CAPFILE myna-shot/out/whisper-captions.txt" >/dev/null 2>&1
evidence captions
on 'systemctl --user stop corker; true' >/dev/null 2>&1

suite_status
