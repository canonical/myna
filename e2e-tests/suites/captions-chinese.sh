#!/usr/bin/env bash
# snapshot: rig
# desktops: gnome
# shard: 9
# requires: E2E_FUNASR_SNAP E2E_ZH_DIR
# Captions of a Chinese video translated to English on a real GNOME session:
# FunASR hears Chinese from an app named Firefox, a Translate to English step
# routes on the language it reports.
#
#   1. only English to Spanish is installed: the box shows the Chinese as
#      heard and its notice names the component to install
#   2. Chinese to English installed: English shows, and the box text changes
#      as often as the draft allows, measured with and without the step
#
# E2E_FUNASR_SNAP / E2E_FUNASR_COMP: myna-funasr and model-sensevoice.
# E2E_ZH_DIR: holds zh.wav (Chinese speech), myna-translation.snap, the
# model-translate-en-es and model-translate-zh-hans-en components and
# myna-text.snap.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=captions-chinese
export SUITE_NAME
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
ZH=${E2E_ZH_DIR:?}

step() { echo "-- $1. $2"; }
captions_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data"; }
caption_is() { echo "$(captions_json) | jq -r '.captions[0].$1 // \"\"' | grep -qiE '$2'"; }
burst() {
    local i
    for i in $(seq -w 1 "$2"); do
        session_shot "$1-$i" >/dev/null 2>&1
        on "$(captions_json) | jq -c '.captions[] | {text, stable, notice}' > myna-shot/out/shots/$SUITE_NAME/$1-$i.json" >/dev/null 2>&1
        sleep 2
    done
}
graph() { # steps-json
    printf '%s' '{"id":"cap-zh","name":"Caption a video","kind":"captions","source":{"kind":"app","name":"Firefox"},"model":{"provider":"myna-funasr"},"steps":'"$1"',"outputs":[{"sink":{"kind":"captions"}}]}'
}
TRANSLATE='[{"task":"text.translate","on":true,"params":{"to":"en"}}]'

step 0 "the rig: FunASR, myna-text, the translation snap with English to Spanish only, the tree's extension"
for f in "$E2E_FUNASR_SNAP" "${E2E_FUNASR_COMP:-}" "$ZH/myna-text.snap" "$ZH/myna-translation.snap" \
    "$ZH/myna-translation+model-translate-en-es.comp" "$ZH/myna-translation+model-translate-zh-hans-en.comp" "$ZH/zh.wav"; do
    [ -n "$f" ] && lxc file push --uid 1000 --gid 1000 "$f" "$VM/home/ubuntu/myna-shot/$(basename "$f")"
done 2>/dev/null
on 'mkdir -p myna-shot/out/shots/captions-chinese Documents' >/dev/null 2>&1
lxc exec "$VM" -- mkdir -p /usr/share/gnome/gnome-shell/extensions
lxc file push -r "$(dirname "$0")/../../extensions/myna-shell" "$VM/usr/share/gnome/gnome-shell/extensions/" >/dev/null 2>&1
lxc exec "$VM" -- mv /usr/share/gnome/gnome-shell/extensions/myna-shell /usr/share/gnome/gnome-shell/extensions/myna-shell@canonical.com
F=myna-shot/$(basename "$E2E_FUNASR_SNAP")
assert_on "FunASR, its model, myna-text and myna-translation (en-es) are installed and connected" \
    "sudo snap install --dangerous $F myna-shot/$(basename "${E2E_FUNASR_COMP:-x}") &&
     sudo snap install --dangerous myna-shot/myna-text.snap &&
     sudo snap install --dangerous myna-shot/myna-translation.snap myna-shot/myna-translation+model-translate-en-es.comp &&
     for s in myna-funasr myna-text myna-translation; do sudo snap connect myna:backend \$s:provider; done; sudo snap connect myna-text:hardware-observe; true"
assert_soon "the daemon is up" "$LIB && wait_until 60 dictation_state_is idle"
assert_on "a null sink and an app named Firefox playing Chinese into it" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null &&
     systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/zh.wav"
on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
gnome_relogin
# The debug tier names each step's language and every skip: batch 68d's red
# (run 52239391413) had neither, so its cause could not be told.
assert_on "the daemon logs at the debug tier" "$LIB && daemon_debug on && wait_until 60 dictation_state_is idle"
on 'systemctl --user restart corker' >/dev/null 2>&1
sleep 5
echo "extension state: $(extension_state)"

step 1 "English to Spanish only: Chinese stays as heard and the notice names the pair"
assert_on "the setup (Translate to English) is stored and on" \
    "$EDIT add '$(graph "$TRANSLATE")' set enabled-caption-graphs \"['cap-zh']\" set captions-opacity 1.0"
assert_soon "the box shows Chinese words" "$(caption_is text '[^ -~]')"
assert_soon "the notice names the Chinese to English component" "$(caption_is notice 'translate-zh-hans-en')"
on "{ pw-dump | jq -r '.[] | select(.type==\"PipeWire:Interface:Node\") | [.id, .info.props[\"application.name\"], .info.props[\"node.name\"], .info.props[\"media.class\"]] | @tsv'; echo ---; cat $STORE; echo ---; systemctl --user status corker --no-pager; journalctl --user --no-pager -u snap.myna.myna.service | tail -30; snap connections myna; gsettings get org.gnome.shell enabled-extensions; ls /usr/share/gnome/gnome-shell/extensions; } > myna-shot/out/diag.txt 2>&1" >/dev/null 2>&1
[ -z "${E2E_ZH_HOLD:-}" ] || sleep "$E2E_ZH_HOLD"
burst missing 3
on "$(captions_json) > myna-shot/out/captions-missing.json" >/dev/null 2>&1

step 2 "Chinese to English installed: English shows, the box stays steady"
assert_on "the pair installs" "sudo snap install --dangerous myna-shot/myna-translation+model-translate-zh-hans-en.comp"
assert_soon "the pair is warmed" "sudo journalctl -u snap.myna-translation.server.service --no-pager | grep -q 'warm bergamot-base-zh-hans-en -> ok'"
assert_soon "the box shows English words" "$(caption_is text '[A-Za-z]{4,} [A-Za-z]{2,} [A-Za-z]{2,}')"
assert_soon "and no notice" "! $(caption_is notice '.')"
burst english 4
on 'python3 -I myna-shot/caption-changes.py 25 myna-shot/out/changes-with-step.json' 2>&1
on "$EDIT add '$(graph '[]')'" >/dev/null 2>&1
sleep 8
on 'python3 -I myna-shot/caption-changes.py 25 myna-shot/out/changes-without-step.json' 2>&1
burst plain 2
on 'systemctl --user stop corker; true' >/dev/null 2>&1
suite_status
