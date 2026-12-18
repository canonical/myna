#!/usr/bin/env bash
# snapshot: rig
# shard: 2
# shellcheck disable=SC2016  # the commands expand in the VM
# requires: E2E_FUNASR_SNAP E2E_NEMOTRON_SNAP E2E_MYNA_DEB
# Dictation on every speech model a person can pick, switched the way a
# person switches (Dictation > As spoken editor > Model > Change the Shared
# Model), with real speech (espeak-ng, tools/speech-clip.py) played through
# the virtual microphone into the field app. The tree's Parakeet, Whisper,
# FunASR and Nemotron are installed and connected side by side as Settings
# connects them (E2E_FUNASR_SNAP/COMP, E2E_NEMOTRON_SNAP/COMP, and the two
# the snapshot has, sideloaded by run-suite.sh).
#
#   0. the rig: the models, the field, the virtual microphone, the indicator
#      (the deb's shell extension after a fresh login on GNOME; the HUD host
#      on Xfce and Plasma), Keep a Record on
#   1-4. Parakeet (what Myna starts on), then FunASR, Nemotron and Whisper
#      in turn (FunASR hears Chinese, see 2b; it is not offered English): the model is made the
#      shared model through Settings (the keyfile names it), an English
#      sentence is dictated, and the daemon's State went recording ->
#      finalizing -> idle with no LastError, the field holds the words, the
#      history entry names the model, that model's server logged the session,
#      the kernel logged no AppArmor denial, the HUD is up and registered
#      and (Xfce, Plasma) its pill was mapped while listening, no toast
#   2b. FunASR hears a Chinese sentence
#   5. the indicator through the states of a real model (Xfce, Plasma): the
#      pill while finalizing (the server held still), and on the refused
#      password field's error
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh; . myna-shot/backends-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
SETTINGS='$HOME/snap/myna/common/.config/glib-2.0/settings'
STORE="$SETTINGS/keyfile"
HISTORY="$SETTINGS/history.jsonl"
S=shots/backends
CHIP="speech model, choose another or open its settings"
SHARED_LIST="waitfor:Used by every setup that does not choose its own model"
SENTENCE='the quick brown fox jumps over the lazy dog'
SENTENCE_ZH='今天天气很好，我们一起去公园散步。'
# What is typed is scored against the whole sentence by character error rate,
# with a limit per backend and language (tools/typed-score.py): a mangled word
# on a starved guest passes, nothing, garbage and the wrong language fail.

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
connected() { echo "snap connections myna | grep -q 'myna:backend.*$1:provider'"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        cp $HISTORY history-$1.jsonl 2>/dev/null
        cp states.log states-$1.log 2>/dev/null
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}

HOSTED=''
case $DESKTOP in xubuntu) HOSTED=x11 ;; kde) HOSTED=layer-shell ;; esac

# indicator_up: the pill's host is running, as the desktop has it.
indicator_check() { # description
    assert_dict "$1: the HUD process is up" 'wait_until 30 hud_up'
    if [ -n "$HOSTED" ]; then
        assert_dict "$1: the pill is mapped while listening" 'wait_until 10 pill_shows'
    fi
}

# clip FILE LANGUAGE-VOICE TEXT: synthesized in the VM (see speech-clip.py).
clip() {
    on "python3 -I myna-shot/speech-clip.py myna-shot/$1 0.5 1.5 $(printf '%q' "$2") >/dev/null" \
        || { echo "FAIL: synthesizing $1"; FAILED=1; }
}

# dictate LABEL SNAP CLIPFILE LANGUAGE SENTENCE: one dictation as a person does it.
dictate() {
    local label=$1 snap=$2 file=$3 lang=$4 sentence=$5 t
    t=$(on 'date +%s')
    assert_dict "$label: the field is cleared" 'field_clear'
    assert_dict "$label: the plain field is focused afresh" 'field_focus other && field_focus plain'
    dict 'states_watch_start; notify_mark'
    dict dictation_toggle
    assert_dict "$label: recording" "dictation_await_recording 30 'states_watch_stop; states_watch_start; notify_mark'"
    indicator_check "$label"
    dict 'sleep 1'
    assert_dict "$label: the clip played" "timeout 120 pw-cat --playback --target \$MIC_SINK myna-shot/$file"
    dict 'sleep 2'
    dict dictation_toggle
    assert_dict "$label: idle after the stop" 'wait_until 180 dictation_state_is idle'
    dict 'sleep 1; states_watch_stop'
    assert_dict "$label: the states went recording, finalizing, idle, never error" 'states_in_order'
    assert_dict "$label: the daemon has no LastError" 'no_last_error'
    assert_dict "$label: something is typed" 'typed() { [ -n "$(field_get plain)" ]; }; wait_until 20 typed'
    dict '[ -n "$(field_get plain)" ]' >/dev/null 2>&1 || dict "heard_report $t"
    dict "echo \"typed: \$(field_get plain)\" | tee -a myna-shot/out/typed-$snap.txt"
    assert_dict "$label: the field is close to the sentence said" \
        "field_get plain | python3 -I myna-shot/typed-score.py $snap $lang '$sentence'"
    assert_soon "$label: the history entry names $snap" \
        "[ \"\$(tail -n1 $HISTORY | jq -r .model)\" = $snap ]"
    assert_on "$label: the history entry heard what the field holds" \
        "[ \"\$(tail -n1 $HISTORY | jq -r .typed)\" = \"\$(jq -r .plain myna-shot/out/field.json)\" ]"
    assert_dict "$label: $snap's server logged the session" \
        "server_log $snap $t | tee myna-shot/out/server-$snap.log | grep -q ."
    assert_dict "$label: no AppArmor denial" "no_apparmor_denial $t"
    assert_dict "$label: no toast (the HUD was registered)" 'no_myna_toast_since_mark'
    evidence "$snap"
}

# switch LABEL SNAP FROM: the editor's Change the Shared Model, through Settings.
switch() {
    local label=$1 snap=$2 from=$3
    shot --polkit cancel \
        waitfor:Diagnostics "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" "waitfor:$from, $CHIP" shot:$S/"$snap"-0-before.png \
        "click:$CHIP" "popclick:Change the Shared Model" "$SHARED_LIST" wait:1 key:Down wait:1 \
        "popclick:$label@$RADIO" wait:3 shot:$S/"$snap"-1-picked.png \
        "waitfor:$label, $CHIP" "gone:Changing to $label failed" "waitfor:$label, $CHIP" shot:$S/"$snap"-2-chosen.png \
        || { echo "FAIL: switching to $label" >&2; FAILED=1; }
    assert_on "$label: the shared model is stored" "grep -q \"speech-model='$snap'\" $STORE"
    assert_on "$label: no prompt was raised" '! grep -q dismissing out/agent.log'
    assert_soon "$label: the daemon is idle on it" "$LIB && dictation_state_is idle"
}

step 0 "the rig: four models connected, the indicator, the microphone, the field"
on 'mkdir -p myna-shot/out'
if [ "$DESKTOP" = gnome ]; then
    lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
    PROXY=$(apt_proxy)
    assert_on "the myna-config deb installs with its dependencies" \
        "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb && dpkg -s myna-config | grep -q '^Status: install ok installed'"
    on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
    gnome_relogin
    if [ "$(extension_state)" = 1 ]; then echo "PASS: the extension is active"; else echo "FAIL: the extension is active"; FAILED=1; fi
else
    install_hud_host_entry
fi
for m in funasr nemotron; do
    M=$(echo "$m" | tr '[:lower:]' '[:upper:]')
    snapvar=E2E_${M}_SNAP compvar=E2E_${M}_COMP
    case $m in funasr) cname=sensevoice ;; nemotron) cname=nemotron-en ;; esac
    lxc file push "${!snapvar}" "$VM/root/myna-$m.snap"
    comp=''
    if [ -n "${!compvar:-}" ]; then
        lxc file push "${!compvar}" "$VM/root/myna-$m+model-$cname.comp"
        comp=/root/myna-$m+model-$cname.comp
    fi
    assert_on "the tree's myna-$m is installed" "sudo snap install --dangerous /root/myna-$m.snap $comp"
done
assert_on "the models are installed" "for p in parakeet whisper funasr nemotron; do snap list myna-\$p >/dev/null || exit 1; done"
for p in parakeet whisper funasr nemotron; do
    assert_on "myna-$p is connected" "$(connected myna-$p) || sudo snap connect myna:backend myna-$p:provider"
done
GS='GSETTINGS_BACKEND=keyfile XDG_CONFIG_HOME=$HOME/snap/myna/common/.config GSETTINGS_SCHEMA_DIR=$HOME/myna-shot/schemas gsettings set com.canonical.Myna.Dictation'
assert_on "Myna's model is Parakeet (what Settings stored when the first was connected), and a record is kept" \
    "glib-compile-schemas myna-shot/schemas && mkdir -p snap/myna/common/.config && $GS speech-model myna-parakeet && $GS processing-history true"
assert_on "espeak-ng is installed" \
    'command -v espeak-ng || { sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq espeak-ng; }'
assert_on "the dictation language is English" "snap run myna.config set language en"
dict journal_mark
assert_on "the daemon is restarted on the new connections" \
    "$LIB && systemctl --user restart snap.myna.myna.service && wait_until 90 dictation_state_is idle"
# Before the restart daemon_debug makes: on GNOME the extension starts the HUD
# with the daemon, and it can register before a mark set afterwards.
dict journal_mark
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
if [ -n "$HOSTED" ]; then
    assert_dict "the HUD host runs the HUD" 'hud_host_start'
    assert_dict "as the session's kind of host ($HOSTED)" "hud_host_kind_is $HOSTED"
fi
assert_dict "the HUD is registered with the daemon" 'wait_until 60 hud_registered'
assert_dict "the toast watch is up" 'notify_watch_start'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
clip en.wav "$SENTENCE"
assert_dict "the clip is playable" 'test -s myna-shot/en.wav'

CUR=Parakeet
step 1 "Parakeet, the model Myna starts on"
dictate Parakeet myna-parakeet en.wav en "$SENTENCE"

# The radios of the list are Parakeet, FunASR, Nemotron, Whisper: Down from
# the focused one selects the next (popclick), so the switches go down the list.
step 2 "FunASR"
switch FunASR myna-funasr "$CUR"; CUR=FunASR
# SenseVoice is the model for Chinese, Japanese and Korean: Myna does not
# offer it English, so 2b is its dictation.
step 2b "FunASR hears Chinese"
# tools/zh-sentence.wav: 今天天气很好，我们一起去公园散步。 as resolute's
# espeak-ng 1.52 says it (-v cmn -s 120), one clip for every release:
# noble's 1.51 reads it as tone numbers, which FunASR took for noise and
# sometimes typed nothing for.
assert_on "the dictation language is Chinese" "snap run myna.config set language zh"
assert_dict "the daemon is idle after the language change" 'wait_until 60 dictation_state_is idle'
dictate "FunASR Chinese" myna-funasr zh-sentence.wav zh "$SENTENCE_ZH"
assert_on "the dictation language is English again" "snap run myna.config set language en"

step 3 "Nemotron"
switch Nemotron myna-nemotron "$CUR"; CUR=Nemotron
dictate Nemotron myna-nemotron en.wav en "$SENTENCE"

step 4 "Whisper (it finalizes in a batch)"
switch Whisper myna-whisper "$CUR"; CUR=Whisper
dictate Whisper myna-whisper en.wav en "$SENTENCE"

step 5 "the indicator through the states of a real model"
if [ -n "$HOSTED" ]; then
    assert_dict "the field is cleared" 'field_clear'
    assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
    dict 'states_watch_start'
    dict dictation_toggle
    assert_dict "recording" "dictation_await_recording 30 'states_watch_stop; states_watch_start'"
    assert_dict "the pill shows while listening" 'wait_until 10 pill_shows'
    dict 'checkpoint 01-listening'
    assert_dict "the server is held still" 'sudo systemctl kill -s STOP --kill-whom=all snap.myna-whisper.server.service'
    dict 'sleep 1'
    assert_dict "the clip played" 'timeout 120 pw-cat --playback --target $MIC_SINK myna-shot/en.wav'
    dict dictation_toggle
    assert_dict "finalizing while the server is held" 'wait_until 20 dictation_state_is finalizing'
    assert_dict "the pill shows while finishing" 'wait_until 10 pill_shows'
    dict 'checkpoint 02-finishing'
    assert_dict "the server answers again" 'sudo systemctl kill -s CONT --kill-whom=all snap.myna-whisper.server.service'
    assert_dict "idle once it answers" 'wait_until 90 dictation_state_is idle'
    assert_dict "the words are typed" 'typed() { field_get plain | python3 -I myna-shot/typed-score.py myna-whisper en "'"$SENTENCE"'"; }; wait_until 30 typed'
    dict 'states_watch_stop'
    assert_dict "the password field is focused" 'field_focus secret'
    dict dictation_toggle
    assert_dict "the press is refused (error state)" 'wait_until 10 dictation_state_is error'
    assert_dict "the pill shows the error" 'wait_until 10 pill_shows'
    dict 'checkpoint 03-error'
    assert_dict "the HUD logged no GTK critical" 'hud_log_clean'
else
    assert_dict "the password field is focused" 'field_focus secret'
    dict dictation_toggle
    assert_dict "the press is refused (error state)" 'wait_until 10 dictation_state_is error'
    assert_dict "the HUD process is still up" 'hud_up'
    assert_dict "no toast was sent" 'no_myna_toast'
fi
evidence final
suite_status
