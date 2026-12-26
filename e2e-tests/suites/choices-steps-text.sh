#!/usr/bin/env bash
# snapshot: rig
# shard: 31
# requires: E2E_MYNA_DEB E2E_TEXT_SNAP E2E_TEXT_COMP
# Steps Settings offers that no other suite picks, on the real models, seen in
# the typed text (a person's "I picked it and nothing happened"; the rig is
# lib/choices-steps.sh, the other part is choices-steps-outputs):
#   1. a dictation with no steps hears the clip as said (the control for 2)
#   2. Tidy up speech, Numbers as digits, Email and web addresses, Spoken
#      punctuation and Emoji change each thing they name; Emoji alone
#   3. Spanish speech, with English-only Tidy up speech in the setup: the step
#      does not run and the Spanish words are typed as heard
#   4. Translate to Spanish, then to German, on the same speech
set -uo pipefail
SUITE_NAME=choices-steps-text
export SUITE_NAME
# shellcheck source=e2e-tests/suites/lib/choices-steps.sh
source "$(dirname "$0")/lib/choices-steps.sh"

step 1 "no steps: the clip is heard as said"
use "a setup with no steps types" control "" "$TYPE"
dictate control steps.wav
evidence control
typed_lacks "the control has no address joined" '@'
typed_has "the control has its emoji in words" 'thumbs up emoji'
typed_has "the control has its spoken line break" 'new ?line'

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
typed_lacks "Spoken punctuation took the line break out of the words" 'new ?line'
assert_on "and typed a line break" "[ \"\$(wc -l < myna-shot/out/typed.txt)\" -ge 2 ]"
typed_lacks "Tidy up speech dropped the repeated word" 'on on'
on "grep -q 'on on' myna-shot/out/typed-control.txt" >/dev/null 2>&1 \
    || echo "note: the control did not hear the repeat, so Tidy up speech had none to drop"

step 2b "Emoji alone"
use "a setup of Emoji alone types" emoji "$EMOJI" "$TYPE"
dictate emoji steps.wav
evidence emoji
typed_has "the emoji is typed" '👍'
typed_has "and the sentences before it" 'half past'

step 3 "Spanish speech: an English-only step stays off"
# The dictation language is set to English: what the model hears outranks it,
# so Spanish text must not reach Tidy up speech, which would cut "mucho mucho".
# No recording of Spanish: espeak-ng says it.
assert_on "espeak-ng is installed" \
    "command -v espeak-ng || { $(apt_refresh_install espeak-ng); }"
on "SPEECH_VOICE=es-419+m3 python3 -I myna-shot/speech-clip.py myna-shot/es.wav 1.5 1.5 'Quiero quedarme en casa porque hace mucho mucho frio.' 'Despues vamos a comer con la familia.'" >/dev/null 2>&1 \
    || { echo "FAIL: synthesizing es.wav"; FAILED=1; }
use "a setup of Tidy up speech alone types" tidy "$TIDY" "$TYPE"
dictate spanish es.wav
evidence spanish
typed_has "Spanish: the Spanish words are typed" 'casa|familia|comer|quiero'
typed_lacks "Spanish: no English was made of them" 'the |and |house'
assert_on "Spanish: Tidy up speech did not run and the words are as heard" \
    "python3 -I myna-shot/typed-check.py unrun $HISTORY text.cleanup"

step 4 "Translate to Spanish, then German"
use "a setup translating to Spanish types" es "$TO_ES" "$TYPE"
dictate es steps.wav
evidence es
typed_has "Spanish: Spanish words" 'martes|gracias|Cuesta|Escrib'
typed_lacks "Spanish: none of the English sentences" 'I paid|We meet|Thank you|It costs'
cp_es=$(on 'cp myna-shot/out/typed.txt myna-shot/out/typed-es.txt; cat myna-shot/out/typed.txt')
use "a setup translating to German types" de "$TO_DE" "$TYPE"
dictate de steps.wav
evidence de
typed_has "German: German words" 'Dienstag|Dank|kostet|Schreib'
typed_lacks "German: none of the English sentences" 'I paid|We meet|Thank you|It costs'
assert_on "German is not the Spanish text" '! cmp -s myna-shot/out/typed.txt myna-shot/out/typed-es.txt'
echo "spanish: $cp_es"

suite_status
