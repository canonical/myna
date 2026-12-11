#!/usr/bin/env bash
# snapshot: rig
# shard: 1
# opt-in
# requires: E2E_CHARLIE_DIR
# Charles' own voice through the whole product: each case of the
# charlie-evals corpus (dev/charlie_evals.py, server/.kb/charlie-evals.md)
# played through the virtual microphone into the field app on every speech
# model the VM has, with the case's language and vocabulary set as Settings
# stores them, and the typed text judged against the case's golden text by
# `dev/charlie_evals.py score`: a case marked as a known failure of a model
# reports XFAIL, and fails the suite the day it passes (XPASS).
#
# The corpus is private and never on a CI runner, so the suite is opt-in.
# run-suite.sh points E2E_CHARLIE_DIR at $MYNA_CHARLIE_EVALS (default
# ~/myna-charlie-evals) when that holds a corpus; without one the run lists
# the suite as not run.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
GS='GSETTINGS_BACKEND=keyfile XDG_CONFIG_HOME=$HOME/snap/myna/common/.config GSETTINGS_SCHEMA_DIR=$HOME/myna-shot/schemas gsettings set com.canonical.Myna.Dictation'
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}

# One line a case: id, language, vocabulary as a GVariant string array, WAV.
python3 -I - "$E2E_CHARLIE_DIR/manifest.json" > "$OUT/cases" <<'PY'
import json, sys
from pathlib import Path
manifest = Path(sys.argv[1])
for clip in json.loads(manifest.read_text())["clips"]:
    vocabulary = "[" + ", ".join(json.dumps(k) for k in clip.get("keywords", [])) + "]"
    print("\t".join((clip["id"], clip["language"], vocabulary, str(manifest.parent / clip["path"]))))
PY
[ -s "$OUT/cases" ] || { echo "FAIL: $E2E_CHARLIE_DIR holds no case"; exit 1; }

on 'mkdir -p myna-shot/out myna-shot/charlie'
# The cases come on fd 3: lxc and on() read stdin.
while IFS=$'\t' read -r -u 3 id _ _ wav; do
    lxc file push --uid 1000 --gid 1000 --mode 0600 "$wav" "$VM/home/ubuntu/myna-shot/charlie/$id.wav"
done 3< "$OUT/cases"

assert_on "the settings schemas are compiled" 'glib-compile-schemas myna-shot/schemas'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
assert_dict "the virtual keyboard is up" 'keys_start'
# GNOME starts in the Overview, where a new window is not focused.
dict 'key escape'
assert_dict "the field app is up" 'field_start'

# shellcheck disable=SC2016 # expands in the VM
read -ra MODELS <<< "$(on 'for p in parakeet whisper funasr nemotron indicconformer; do snap list myna-$p >/dev/null 2>&1 && printf "myna-%s " $p; done')"
[ ${#MODELS[@]} != 0 ] || { echo "FAIL: the VM has no speech model"; exit 1; }
echo "models: ${MODELS[*]}"

# The daemon reads its settings when it starts: restarted only when the
# model, language or vocabulary a case needs differs from the last case's.
CURRENT=''
typed='{}'
for model in "${MODELS[@]}"; do
    assert_on "$model is connected" \
        "snap connections myna | grep -q 'myna:backend.*$model:provider' || sudo snap connect myna:backend $model:provider"
    while IFS=$'\t' read -r -u 3 id language vocabulary _; do
        want="$model $language $vocabulary"
        if [ "$want" != "$CURRENT" ]; then
            assert_on "$id on $model: $language, vocabulary $vocabulary" \
                "$GS speech-model $model && $GS vocabulary $(printf '%q' "$vocabulary") && snap run myna.config set language $language"
            assert_dict "$id on $model: the daemon is idle after a restart" \
                'systemctl --user restart snap.myna.myna.service && wait_until 90 dictation_state_is idle'
            CURRENT=$want
        fi
        assert_dict "$id on $model: the field is cleared and focused" \
            'field_clear && field_focus other && field_focus plain'
        dict dictation_toggle
        assert_dict "$id on $model: recording" 'wait_until 30 dictation_state_is recording'
        dict 'sleep 1'
        assert_dict "$id on $model: the recording played" \
            "timeout 120 pw-cat --playback --target \$MIC_SINK myna-shot/charlie/$id.wav"
        dict 'sleep 2'
        dict dictation_toggle
        assert_dict "$id on $model: idle after the stop" 'wait_until 180 dictation_state_is idle'
        dict 'sleep 1'
        text=$(dict 'field_get plain')
        echo "$id on $model typed: $text"
        typed=$(jq --arg id "$id" --arg m "$model" --arg t "$text" '.[$id][$m] = $t' <<< "$typed")
    done 3< "$OUT/cases"
done

echo "$typed" > "$OUT/typed.json"
if MYNA_CHARLIE_EVALS=$E2E_CHARLIE_DIR python3 "$REPO/dev/charlie_evals.py" score "$OUT/typed.json"; then
    echo "PASS: every case typed its golden text, or failed as marked"
else
    echo "FAIL: a case missed its golden text, or a known failure passes now (see above)"
    FAILED=1
fi
suite_status
