#!/usr/bin/env bash
# snapshot: translation
# shard: 12
# requires: E2E_MYNA_DEB E2E_TEXT_SNAP E2E_TEXT_COMP
# Translate to Spanish, then to German, on the same speech, picked on the
# installed snap and deb (the rig is lib/choices-steps.sh).
set -uo pipefail
SUITE_NAME=choices-steps-translate
export SUITE_NAME
# shellcheck source=e2e-tests/suites/lib/choices-steps.sh
source "$(dirname "$0")/lib/choices-steps.sh"

step 3 "Translate to Spanish, then German"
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
