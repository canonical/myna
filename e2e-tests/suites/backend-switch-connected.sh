#!/usr/bin/env bash
# snapshot: rig
# shard: 24
# shellcheck disable=SC2016  # the commands expand in the VM
# requires: E2E_FUNASR_SNAP
# Changing the shared model (the As spoken editor's Model control,
# Change the Shared Model) on a machine that grew one model at a time:
# parakeet, whisper and funasr connected side by side with the curated text
# provider. Choosing a model that is already connected needs no prompt and no
# failure dialog (snapd's wiring is what the window plans from), and choosing
# one that is not still connects it beside the rest.
# E2E_FUNASR_SNAP and E2E_FUNASR_COMP (its model-sensevoice component) name
# the myna-funasr to sideload beside the others.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}

S=shots/backend-switch-connected
CHIP="speech model, choose another or open its settings"
SHARED_LIST="waitfor:Used by every setup that does not choose its own model"
connected() { echo "snap connections myna | grep -q 'myna:backend.*$1:provider'"; }

assert_on "precondition: backend is parakeet" "$(connected myna-parakeet)"

# What Settings stored when the first model was connected (pin_myna_model).
on 'glib-compile-schemas myna-shot/schemas && mkdir -p snap/myna/common/.config && GSETTINGS_BACKEND=keyfile XDG_CONFIG_HOME=$HOME/snap/myna/common/.config GSETTINGS_SCHEMA_DIR=$HOME/myna-shot/schemas gsettings set com.canonical.Myna.Dictation speech-model myna-parakeet' \
    || { echo "could not store Myna's model" >&2; exit 1; }
lxc file push "$E2E_FUNASR_SNAP" "$VM/root/myna-funasr.snap"
comp=''
if [ -n "${E2E_FUNASR_COMP:-}" ]; then
    lxc file push "$E2E_FUNASR_COMP" "$VM/root/myna-funasr+model-sensevoice.comp"
    comp=/root/myna-funasr+model-sensevoice.comp
fi
lxc exec "$VM" -- snap install --dangerous /root/myna-funasr.snap $comp
on "sudo snap install $BACKEND_CHANNEL_OPT myna-text"' && for p in myna-text myna-whisper myna-funasr; do sudo snap connect myna:backend $p:provider; done; systemctl --user restart snap.myna.myna.service' \
    || { echo "could not connect the models side by side" >&2; exit 1; }
for p in parakeet whisper funasr text; do
    assert_on "myna-$p is connected beside the others" "$(connected myna-$p)"
done

# Whisper, FunASR and Parakeet are connected: choosing FunASR as the shared
# model connects nothing, prompts for nothing and fails nothing.
shot --polkit cancel \
    waitfor:Diagnostics "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" "waitfor:$CHIP" shot:$S/00-start.png "waitfor:Parakeet, $CHIP" shot:$S/01-parakeet.png \
    "click:$CHIP" "popclick:Change the Shared Model" "$SHARED_LIST" wait:1 key:Down wait:1 \
    "popclick:FunASR@$RADIO" settle:3 shot:$S/02-picked.png \
    "waitfor:FunASR, $CHIP" "gone:Changing to FunASR failed" "waitfor:FunASR, $CHIP" shot:$S/03-funasr.png \
    || { echo "switch to a connected model failed" >&2; exit 1; }
assert_on "no prompt was raised for a connected model" '! grep -q dismissing out/agent.log'
assert_on "the shared model is stored" "grep -q \"speech-model='myna-funasr'\" snap/myna/common/.config/glib-2.0/settings/keyfile"
assert_on "all four stay connected" 'test "$(snap connections myna | grep -c "myna:backend")" = 4'

# And a dictation runs, with the model Myna now names.
on 'mkdir -p myna-shot/out'
# FunASR is not offered English: it hears the Chinese sentence.
lxc file push --uid 1000 --gid 1000 "$REPO/e2e-tests/tools/zh-sentence.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "the dictation language is Chinese" "snap run myna.config set language zh"
assert_dict "the daemon is idle on the new model" "wait_until 60 dictation_state_is idle"
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused and the window active" 'field_focus plain'
assert_dict "the field starts empty" 'field_clear'
dict dictation_toggle
assert_dict "recording" 'dictation_await_recording 20'
dict 'sleep 12'
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'
assert_dict "words were typed into the field" 'wait_until 30 test -n "$(field_get plain)"'
dict 'echo "field: $(field_get plain)" > myna-shot/out/field.txt; journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > myna-shot/out/daemon.log 2>&1'
assert_on "the daemon reached a backend for it" 'grep -q "backend: connected to" myna-shot/out/daemon.log'

# A model not connected yet connects beside the others.
old_pid=$(on "$LIB; daemon_pid" 2>/dev/null)
on 'sudo snap disconnect myna:backend myna-whisper:provider' || exit 1
assert_dict "the daemon restarted without Whisper" "daemon_replaced '$old_pid'"
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" "waitfor:FunASR, $CHIP" \
    "click:$CHIP" "popclick:Change the Shared Model" "$SHARED_LIST" wait:1 key:Down wait:1 \
    "popclick:Whisper@$RADIO" settle:3 shot:$S/04-picked.png \
    "$(poll "$(connected myna-whisper)")" \
    "waitfor:Whisper, $CHIP" "gone:Changing to Whisper failed" "waitfor:Whisper, $CHIP" shot:$S/05-whisper.png \
    || { echo "switch to a model not yet connected failed" >&2; exit 1; }
for p in parakeet whisper funasr text; do
    assert_on "myna-$p is connected after the switch" "$(connected myna-$p)"
done
suite_status
