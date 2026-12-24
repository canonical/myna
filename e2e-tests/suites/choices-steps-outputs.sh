#!/usr/bin/env bash
# snapshot: rig
# shard: 15
# requires: E2E_MYNA_DEB E2E_TEXT_SNAP E2E_TEXT_COMP
# Outputs and file setups no other suite picks: three outputs at once (types,
# copies to the clipboard, writes the file), and a file setup on Whisper with
# a step, to a text file and to the clipboard (the rig is
# lib/choices-steps.sh).
set -uo pipefail
SUITE_NAME=choices-steps-outputs
export SUITE_NAME
# shellcheck source=e2e-tests/suites/lib/choices-steps.sh
source "$(dirname "$0")/lib/choices-steps.sh"

step 4 "three outputs at once: typed, on the clipboard, in a file"
CLIPBOARD_SINK=',{"sink":{"kind":"clipboard"}}'
# shellcheck disable=SC2016 # expands in the VM
OUTFILE='$HOME/Documents/Myna/three.txt'
GRANTED=$(printf '{"sink":{"kind":"file","path":"/home/ubuntu/Documents/Myna/three.txt","grant":"@GRANT@"}}')
assert_on "the file is shared with the daemon and the setup names all three outputs" \
    "$EDIT add \"\$(python3 myna-shot/grant-file.py $OUTFILE '$(setup three "$EMOJI" "$TYPE$CLIPBOARD_SINK,$GRANTED")')\" set active-dictation-graph \"'three'\""
dictate three steps.wav
evidence three
typed_has "typed, with the step" '👍'
typed_lacks "and not in words" 'thumbs up emoji'
assert_dict "the field is cleared, then pasted into" 'field_clear && field_focus other && field_focus plain && paste_chord'
assert_dict "the clipboard holds the dictation, with the step" "held() { field_get plain | grep -q '👍'; }; wait_until 20 held"
assert_wait "the file holds it, with the step" "grep -q '👍' $OUTFILE"

step 5 "a file setup on Whisper with Numbers and Translate"
assert_on "the dictation setups are taken away" "$EDIT unset active-dictation-graph && $EDIT remove three"
on 'cp myna-shot/speech.wav Documents/amount.wav; cp myna-shot/speech.wav Documents/other.wav'
FILE_SETUP='{"id":"file-whisper","name":"Whisper to Spanish","kind":"file","model":{"provider":"myna-whisper"},"steps":[{"task":"text.numbers","on":true},{"task":"text.translate","on":true,"params":{"to":"es"}}],"outputs":[]}'
assert_on "the file setup is stored" "sed -i '/^graphs=/d' $STORE && $EDIT add '$FILE_SETUP'"
assert_soon "the daemon is idle" "$LIB && wait_until 60 dictation_state_is idle"
shot --polkit allow --monitor "choices-steps-file-$REL" \
    waitfor:Diagnostics "tab:Transcribe" \
    "sh:./myna-config /home/ubuntu/Documents/amount.wav" \
    "$(slowpoll "test -s $DOCS/amount.txt")" \
    "waitfor:Saved to ~/Documents/Myna/amount.txt" shot:$S/05-saved.png \
    || { echo "the file did not save" >&2; FAILED=1; }
assert_on "the text file is Spanish, none of it English" \
    "grep -qiE '$ES_WORDS' $DOCS/amount.txt && ! grep -qiE '$EN_WORDS' $DOCS/amount.txt && cat $DOCS/amount.txt"
on "cp $DOCS/amount.txt myna-shot/out/file-steps.txt" >/dev/null 2>&1
FILE_CLIP='{"id":"file-clip","name":"To the clipboard","kind":"file","model":{"provider":"myna-whisper"},"steps":[{"task":"text.numbers","on":true},{"task":"text.translate","on":true,"params":{"to":"es"}}],"outputs":[{"sink":{"kind":"clipboard"}}]}'
assert_on "the file setup with the clipboard alone is stored" "sed -i '/^graphs=/d' $STORE && $EDIT add '$FILE_CLIP'"
shot --polkit allow --monitor "choices-steps-file-clip-$REL" \
    waitfor:Diagnostics "tab:Transcribe" \
    "sh:./myna-config /home/ubuntu/Documents/other.wav" \
    "$(slowpoll "$FILE_RESULT | grep -q other")" \
    "waitfor:Copied to the clipboard" shot:$S/06-copied.png \
    || { echo "the file was not reported as copied" >&2; FAILED=1; }
assert_dict "the field is cleared, then pasted into" 'field_clear && field_focus other && field_focus plain && paste_chord'
assert_dict "the clipboard holds the Spanish text" "held() { field_get plain | grep -qiE '$ES_WORDS'; }; wait_until 20 held"
assert_dict "and none of the English words" "! field_get plain | grep -qiE '$EN_WORDS'"
evidence file

suite_status
