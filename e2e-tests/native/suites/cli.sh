#!/usr/bin/env bash
# Myna installed by `make install` on a machine with no snapd, driven through
# the `myna` command line, which needs no daemon: the install and its
# providers under systemd's user manager, the models `myna-models` fetched,
# and every subcommand against them. Speech is real (Whisper tiny, read
# aloud by the voice, or played into the virtual microphone), so a word that
# is wrong is a failure, but the assertions match words, not sentences.
#
#   1. no snapd, and the install's manifest
#   2. install/live-check.sh: sockets, activation on connect, restart, stop
#   3. myna-models: what is installed verifies, a listing names it
#   4. models, status, devices, config
#   5. transcribe a file, then speak a text into a file and transcribe it
#   5b. with no model installed, transcribe names `myna-models install`
#   6. process runs a setup's steps on text
#   7. dictate and captions from the microphone
# shellcheck disable=SC2016 # the assertions expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/../../suites/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'

echo "-- 1. no snapd, an installed Myna"
assert_on "no snap command" '! command -v snap'
assert_on "no snapd state" '[ ! -e /var/lib/snapd ] && [ ! -e /snap ]'
assert_on "the snapd package is not installed" '! dpkg-query -W -f="\${Status}" snapd 2>/dev/null | grep -q "install ok installed"'
assert_on "the install manifest is there" 'test -s /usr/local/share/myna/install-manifest'
assert_on "the daemon unit is enabled for every login" 'systemctl --user is-enabled myna-desktop.service'

echo "-- 2. the install under systemd's user manager"
lxc file push --uid 1000 --gid 1000 --mode 0755 "$REPO/install/live-check.sh" "$VM/home/ubuntu/myna-shot/live-check.sh"
# The session started the daemon, and with it the providers it warms; the
# check starts from sockets that listen and nothing running.
on 'systemctl --user stop myna-desktop.service "myna-*.socket" "myna-*.service"' >/dev/null
# The session started the daemon, and with it the providers it warms; the
# check starts from sockets that listen and nothing running.
on 'systemctl --user stop myna-desktop.service "myna-*.socket" "myna-*.service"' >/dev/null
assert_on "install/live-check.sh passes" 'cd myna-shot && timeout 300 ./live-check.sh /usr/local > out/live-check.log 2>&1; rc=$?; tail -5 out/live-check.log; exit $rc'
# live-check leaves every unit stopped; the providers listen again as after a login.
on 'systemctl --user start myna-text.socket myna-piper.socket myna-server@whisper.socket myna-desktop.service' >/dev/null

echo "-- 3. myna-models"
assert_on "the models verify" 'myna-models verify model-tiny-ct2 voice-en-us-ljspeech | grep -c ": ok" | grep -qx 2'
assert_on "the listing names the speech model" 'myna-models list --ids | grep -qx model-tiny-ct2'
assert_on "nothing was fetched into a Hugging Face cache" '[ ! -e ~/.cache/huggingface ]'

echo "-- 4. models, status, devices, config"
assert_on "myna models finds the speech, text and voice providers" \
    'out=$(myna models); echo "$out" | grep -q "^speech.*myna-whisper" && echo "$out" | grep -q "^text.*myna-text" && echo "$out" | grep -q "^voice.*myna-piper"'
assert_on "myna status sees the daemon" 'myna status --json | jq -e ".daemon.reachable == true"'
assert_on "myna devices lists the virtual microphone" 'myna devices | grep -q myna-e2e-mic'
assert_on "config reads a key" 'myna config get captions-fade-on-pause --json | jq -e ".entry.key == \"captions-fade-on-pause\""'
assert_on "config writes it, and reset restores it" \
    'myna config set captions-fade-on-pause false && [ "$(myna config get captions-fade-on-pause --json | jq -r .entry.value)" = false ] \
    && myna config reset captions-fade-on-pause && [ "$(myna config get captions-fade-on-pause --json | jq -r .entry.value)" = true ]'

echo "-- 5. transcribe and speak"
assert_on "transcribe a file" 'myna transcribe myna-shot/en-sentence.wav 2>/dev/null | grep -qi "quick brown fox"'
assert_on "transcribe --json carries the text" 'myna transcribe myna-shot/en-sentence.wav --json 2>/dev/null | jq -e "(.text // \"\") | test(\"fox\"; \"i\")"'
assert_on "speak writes a WAV" 'myna speak --wav myna-shot/out/said.wav "The quick brown fox jumps over the lazy dog." 2>/dev/null && [ "$(stat -c %s myna-shot/out/said.wav)" -gt 20000 ]'
assert_on "the voice's WAV transcribes back to its words" 'myna transcribe myna-shot/out/said.wav 2>/dev/null | grep -qiE "brown fox|lazy dog"'
assert_on "speak plays through the sound server" 'myna speak "Hello." 2>&1 | grep -q "playing"'
assert_on "a missing file fails with the contract's exit status" 'myna transcribe /nonexistent.wav --json >/dev/null 2>&1; [ $? = 1 ]'

echo "-- 5b. a provider with no model says why"
# A drop-in points the provider's model search path at nothing; it starts
# afresh on the next connection, and the drop-in goes when the case is done.
DROPIN='$HOME/.config/systemd/user/myna-server@whisper.service.d'
on "systemctl --user stop myna-desktop.service myna-server@whisper.service myna-server@whisper.socket; mkdir -p $DROPIN; printf '[Service]\nEnvironment=MYNA_MODELS=/nonexistent\n' > $DROPIN/nomodel.conf; systemctl --user daemon-reload; systemctl --user start myna-server@whisper.socket" >/dev/null
assert_on "transcribe names the command that installs a model" \
    'myna transcribe myna-shot/en-sentence.wav 2>&1 | grep -q "myna-models install model-tiny-ct2"'
assert_on "--json says it in the error message" \
    'myna transcribe myna-shot/en-sentence.wav --json 2>/dev/null | jq -e "(.error.message // \"\") | test(\"myna-models install model-tiny-ct2\")"'
on "rm -rf $DROPIN; systemctl --user daemon-reload; systemctl --user stop myna-server@whisper.service myna-server@whisper.socket; systemctl --user start myna-server@whisper.socket myna-desktop.service" >/dev/null
assert_on "with the model back, transcribe works and the note is gone" \
    'myna transcribe myna-shot/en-sentence.wav 2>/dev/null | grep -qi "quick brown fox" \
    && [ ! -e "$XDG_RUNTIME_DIR/myna/providers/myna-whisper/refused.txt" ]'

echo "-- 6. process"
assert_on "the Numbers step turns words into digits" \
    'echo "i have twenty three apples" | myna process --setup clean-and-tidy --language en 2>/dev/null | grep -q "23 apples"'
assert_on "--json names the steps that ran" \
    'echo "twenty three" | myna process --setup clean-and-tidy --language en --json | jq -e "[.processing.steps[].task] | index(\"text.numbers\")"'
assert_on "an unknown setup is an error in the envelope" \
    '[ "$(echo x | myna process --setup nope --json | jq -r .error.code)" = unknown_setup ]'

echo "-- 7. dictate and captions from the microphone"
assert_on "the virtual microphone is the default source" "$LIB; mic_make_default && default_source_is myna-e2e-mic"
on "$LIB; mic_start myna-shot/en-sentence.wav" >/dev/null
assert_on "dictate prints what the microphone heard" 'timeout 120 myna dictate --stdout --seconds 12 2>/dev/null | grep -qiE "quick,? brown fox"'
assert_on "captions end with the whole committed text" \
    'timeout 120 myna captions --seconds 12 --json 2>/dev/null | tail -1 | jq -e "select(.event == \"end\") | .text | test(\"fox\"; \"i\")"'
on "$LIB; mic_stop" >/dev/null 2>&1
assert_on "no unit failed" '[ -z "$(systemctl --user --failed --no-legend)" ] || { systemctl --user --failed --no-pager; exit 1; }'

suite_status
