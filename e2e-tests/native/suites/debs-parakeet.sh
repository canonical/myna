#!/usr/bin/env bash
# opt-in
# One real speech model on the native packages: Parakeet TDT int8 on the
# archive's python3-onnxruntime (myna-server-onnx), hearing a recorded person
# through the virtual microphone and typing the words into a field through the
# installed daemon and IBus. native/run.sh --debs, with
# the default models-debs.
#
#   1. the model is installed and the runtime is the archive's, not a wheel
#   2. myna transcribe reads the recording through Parakeet
#   3. a toggle dictates the recording into a plain field
# shellcheck disable=SC2016 # the assertions expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/../../suites/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
CLIP=voice-past-dictations-reading-1.wav

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/e2e-tests/tools/$CLIP" "$VM/home/ubuntu/myna-shot/clip.wav"

echo "-- 1. the model and the runtime"
assert_on "myna-server-onnx is installed" "dpkg-query -W -f='\${Status}' myna-server-onnx | grep -q 'install ok installed'"
assert_on "the model verifies" 'myna-models verify model-parakeet-int8 | grep -q ": ok"'
assert_on "the runtime is the archive's ONNX Runtime 1.23" \
    '/usr/bin/python3 -c "import onnxruntime as o; print(o.__version__, o.__file__)" | tee myna-shot/out/ort.txt | grep -q "^1\.23"'
assert_on "no venv and no wheel: nothing of Myna under ~/.local or /usr/lib/myna/*/bin" \
    '[ ! -e /usr/lib/myna/parakeet ] && [ ! -d ~/.local/lib ]'

echo "-- 2. myna transcribe"
assert_on "the speech provider is Parakeet" 'systemctl --user stop myna-server@fake.socket myna-server@fake.service 2>/dev/null; systemctl --user start myna-server@parakeet.socket && systemctl --user restart myna-desktop.service'
assert_on "transcribe returns words" \
    'timeout 300 myna transcribe myna-shot/clip.wav 2>myna-shot/out/transcribe.err | tee myna-shot/out/transcribed.txt | wc -w | awk "{exit !(\$1 >= 3)}"'
echo "heard: $(on 'cat myna-shot/out/transcribed.txt' 2>/dev/null)"

echo "-- 3. a toggle dictates the recording"
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/clip.wav'
assert_dict "the field app is up" 'field_start'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field is focused" 'field_focus plain'
assert_dict "the field starts empty" 'field_clear'
dict dictation_toggle
assert_dict "recording" 'wait_until 60 dictation_state_is recording'
sleep 5
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 60 dictation_state_is idle'
assert_dict "the recording's words reached the field" \
    'words_in_field() { field_get plain | grep -qi "morning train was late"; }; wait_until 30 words_in_field'
echo "typed: $(dict 'field_get plain' 2>/dev/null)"
dict 'cp field.json myna-shot/out/field-parakeet.json 2>/dev/null; journalctl --user -u myna-desktop.service --no-pager -o short-precise > myna-shot/out/daemon.log 2>&1; true' >/dev/null 2>&1
assert_on "no unit failed" '[ -z "$(systemctl --user --failed --no-legend)" ] || { systemctl --user --failed --no-pager; exit 1; }'

suite_status
