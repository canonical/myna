#!/usr/bin/env bash
# snapshot: rig
# shard: 14
# shellcheck disable=SC2016  # the commands expand in the VM
# requires: E2E_PARAKEET_SNAP E2E_PARAKEET_COMP E2E_MYNA_SNAP E2E_MYNA_DEB
# What a person gets from the tree's Parakeet when they speak a language it
# cannot follow: a Korean sentence (tools/ko-sentence.wav, FLEURS, CC-BY-4.0)
# and an English one (tools/en-sentence.wav, first, to load the model), played
# through the virtual microphone into the field app. The Korean dictation leaves
# the field empty and tells the person, through the pill's StatusMessage
# (the HUD's pill), that Parakeet cannot follow 한국어 (the language's own name); the English one is typed
# as it always was. Each state is photographed.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh; . myna-shot/backends-lib.sh'
SENTENCE='the quick brown fox jumps over the lazy dog'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}

HOSTED=''
case $DESKTOP in xubuntu) HOSTED=x11 ;; kde) HOSTED=layer-shell ;; esac

on 'mkdir -p myna-shot/out'
START=$(on 'date +%s')
if [ "$DESKTOP" = gnome ]; then
    lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
    assert_apt "the myna-config deb installs with its dependencies" /root/myna-config.deb -- "dpkg -s myna-config | grep -q '^Status: install ok installed'"
    on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
    gnome_relogin
else
    install_hud_host_entry
fi
assert_on "the tree's Parakeet is installed and connected" \
    "snap list myna-parakeet >/dev/null && snap connections myna | grep -q 'myna:backend.*myna-parakeet:provider'"
GS='GSETTINGS_BACKEND=keyfile XDG_CONFIG_HOME=$HOME/snap/myna/common/.config GSETTINGS_SCHEMA_DIR=$HOME/myna-shot/schemas gsettings set com.canonical.Myna.Dictation'
assert_on "Myna's model is Parakeet and the language English" \
    "glib-compile-schemas myna-shot/schemas && mkdir -p snap/myna/common/.config && $GS speech-model myna-parakeet && snap run myna.config set language en"
dict journal_mark
assert_on "the daemon is restarted on the connection" \
    "$LIB && systemctl --user restart snap.myna.myna.service && wait_until 90 dictation_state_is idle"
if [ -n "$HOSTED" ]; then
    assert_dict "the HUD host runs the HUD" 'hud_host_start'
fi
assert_dict "the HUD is registered with the daemon" 'wait_until 60 hud_registered'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'

# dictate LABEL CLIP: one dictation as a person does it, the clip's length
# plus a pause, then the stop.
dictate() {
    local label=$1 clip=$2
    assert_dict "$label: the field is cleared" 'field_clear'
    assert_dict "$label: the plain field is focused afresh" 'field_focus other && field_focus plain'
    dict dictation_toggle
    assert_dict "$label: recording" 'dictation_await_recording 30'
    dict 'sleep 1'
    assert_dict "$label: the clip played" "timeout 120 pw-cat --playback --target \$MIC_SINK myna-shot/$clip"
    dict 'sleep 2'
    dict dictation_toggle
    assert_dict "$label: idle after the stop" 'wait_until 180 dictation_state_is idle'
    assert_dict "$label: the daemon has no LastError" 'no_last_error'
}

dictate "English" en-sentence.wav
assert_dict "English: the field is close to the sentence said" \
    "typed() { field_get plain | python3 -I myna-shot/typed-score.py myna-parakeet en '$SENTENCE'; }; wait_until 30 typed"
assert_dict "English: and holds no marker" '! field_get plain | grep -q "speech\]"'
dict 'CHECKPOINT_SUITE=dictation-language-guard checkpoint 03-english'
dict "echo \"typed: \$(field_get plain)\" | tee myna-shot/out/typed-english.txt"

# What was said stays out of every log and out of the Diagnostics report. The
# phrases are built in the VM, so no sudo line carries them into the journal
# this reads.
PHRASES='quick brown|brown fox|lazy dog|jumps over'
SINCE='--no-pager --since @$(cat $JOURNAL_MARK)'
assert_dict "English: the user journal (daemon, HUD, Settings) holds none of what was said" \
    "[ \$(journalctl --user $SINCE | wc -l) -gt 5 ] && ! journalctl --user $SINCE | grep -iE '$PHRASES'"
assert_dict "English: the Parakeet server's journal holds none of it" \
    "! sudo journalctl -u 'snap.myna-parakeet*' $SINCE | grep -iE '$PHRASES'"
REPORT='Diagnostic report@text'
shot waitfor:Diagnostics "tab:Diagnostics" "waittext:$REPORT=Onboarding" "savetext:$REPORT=diagnostics.txt" \
    || { echo "FAIL: the Diagnostics report could not be read"; FAILED=1; }
assert_dict "English: the Diagnostics report holds none of what was said" \
    "[ -s myna-shot/out/diagnostics.txt ] && ! grep -iE '$PHRASES' myna-shot/out/diagnostics.txt"

# The first dictation after a start spends its first seconds loading the model;
# the English one above has done that, so the Korean one is heard whole.
# The notice is what the HUD shows when the dictation ends: the guard has
# heard 6 s of the clip by then and the field has been given nothing.
assert_dict "Korean: the field is cleared" 'field_clear'
assert_dict "Korean: the plain field is focused afresh" 'field_focus other && field_focus plain'
dict dictation_toggle
assert_dict "Korean: recording" 'dictation_await_recording 30'
dict 'sleep 1'
assert_dict "Korean: the clip played" 'timeout 120 pw-cat --playback --target $MIC_SINK myna-shot/ko-sentence.wav'
dict 'sleep 2'
dict dictation_toggle
assert_dict "Korean: the pill turns to a notice" 'wait_until 60 dictation_state_is notice'
dict 'CHECKPOINT_SUITE=dictation-language-guard checkpoint 01-korean-notice'
dict 'dictation_prop StatusMessage | tee myna-shot/out/notice-korean.txt'
assert_dict "Korean: the notice says Parakeet cannot follow Korean, in its own name" \
    'dictation_prop StatusMessage | grep -q "Parakeet cannot follow 한국어"'
assert_dict "Korean: the daemon's BackendWarning says so too" \
    'dictation_prop BackendWarning | grep -q "Parakeet cannot follow 한국어"'
if [ -n "$HOSTED" ]; then
    assert_dict "Korean: the pill shows the notice" 'wait_until 10 pill_shows'
fi
assert_dict "Korean: idle after the stop" 'wait_until 180 dictation_state_is idle'
assert_dict "Korean: the daemon has no LastError" 'no_last_error'
assert_dict "Korean: nothing was typed into the field" '[ -z "$(field_get plain)" ]'
dict 'CHECKPOINT_SUITE=dictation-language-guard checkpoint 02-korean-field'

assert_dict "no AppArmor denial" "no_apparmor_denial $START"
suite_status
