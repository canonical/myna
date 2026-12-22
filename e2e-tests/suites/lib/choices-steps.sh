#!/usr/bin/env bash
# Shared by the choices-steps-* suites: the helpers, the clip and the rig
# (step 0), which each part sets up for itself from the same snapshot.
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"

REPO=$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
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

# What the steps see: one sentence each, with a pause between.
# The last three are filler: no step's words go in the last chunks.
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
# shellcheck disable=SC2016 # expands in the VM
slowpoll() { printf 'sh:end=$(($(date +%%s) + 300)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        cp typed.txt typed-$1.txt 2>/dev/null
        grep -E '^(graphs|active-dictation-graph|enabled-caption-graphs)=' $STORE > keyfile-$1.txt 2>&1
        cp $HISTORY history-$1.jsonl 2>/dev/null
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
    printf '{"id":"%s","name":"%s","kind":"dictation","model":{"provider":"%s"},"steps":[%s],"outputs":[%s]}' \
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
# lost_piece DESCRIPTION: fails when a chunk the daemon committed is not in
# the field.
lost_piece() {
    assert_on "$1: every chunk the daemon committed is in the field" \
        "python3 -I myna-shot/typed-check.py joined myna-shot/out/pieces-$1.json myna-shot/out/typed.txt"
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
if [ "$DESKTOP" = gnome ]; then
    on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
    gnome_relogin
    echo "extension state: $(extension_state)"
    if [ "$(extension_state)" = 1 ]; then echo "PASS: the extension is active"; else echo "FAIL: the extension is active"; FAILED=1; fi
fi
assert_on "the daemon is restarted on the new connections" \
    "systemctl --user restart snap.myna.myna.service && $LIB && wait_until 60 dictation_state_is idle"
assert_soon "the daemon lists the text steps and the translation" \
    "$MODELS | grep -q text.emoji && $MODELS | grep -q text.addresses && $MODELS | grep -q text.translate"
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
# Xfce's and Plasma's clipboard owner is the HUD, which the deb's autostart
# entry hosts at the next login; the session predates the deb.
[ "$DESKTOP" = gnome ] || assert_dict "the status indicator that owns the clipboard is up" 'hud_host_start'
clip steps.wav 1.5 1.5 "${SAID[@]}"
on "systemctl --user restart snap.myna.myna.service; true" >/dev/null 2>&1
assert_soon "the daemon is idle" "$LIB && wait_until 60 dictation_state_is idle"

assert_on "the record of past dictations is on" "sed -i '\$a processing-history=true' $STORE && grep -q '^processing-history=true' $STORE"
