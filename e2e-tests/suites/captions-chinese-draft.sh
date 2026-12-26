#!/usr/bin/env bash
# snapshot: rig
# desktops: gnome
# shard: 20
# requires: E2E_FUNASR_SNAP E2E_ZH_DIR
# Captions of a Chinese video that never pauses long enough for FunASR to
# commit: with Translate to English set and no language, English shows from
# the drafts soon after the first one (FunASR's cold start is not timed) and
# no notice says a step could not run.
#
# E2E_FUNASR_SNAP / E2E_FUNASR_COMP: myna-funasr and model-sensevoice.
# E2E_ZH_DIR: as for captions-chinese, with zh.wav that speaks past the
# commit point.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=captions-chinese-draft
export SUITE_NAME
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
ZH=${E2E_ZH_DIR:?}
FIRST_ENGLISH_WITHIN=${E2E_FIRST_ENGLISH_WITHIN:-12}
LONGEST_WITHOUT_ENGLISH=${E2E_LONGEST_WITHOUT_ENGLISH:-10}
GRAPH='{"id":"cap-zh","name":"Caption a video","kind":"captions","source":{"kind":"app","name":"Firefox"},"model":{"provider":"myna-funasr"},"steps":[{"task":"text.translate","on":true,"params":{"to":"en"}}],"outputs":[{"sink":{"kind":"captions"}}]}'

for f in "$E2E_FUNASR_SNAP" "${E2E_FUNASR_COMP:-}" "$ZH/myna-text.snap" "$ZH/myna-translation.snap" \
    "$ZH/myna-translation+model-translate-zh-hans-en.comp" "$ZH/zh.wav"; do
    [ -n "$f" ] && lxc file push --uid 1000 --gid 1000 "$f" "$VM/home/ubuntu/myna-shot/$(basename "$f")"
done 2>/dev/null
on 'mkdir -p myna-shot/out Documents' >/dev/null 2>&1
lxc exec "$VM" -- mkdir -p /usr/share/gnome/gnome-shell/extensions
lxc file push -r "$(dirname "$0")/../../extensions/myna-shell" "$VM/usr/share/gnome/gnome-shell/extensions/" >/dev/null 2>&1
lxc exec "$VM" -- mv /usr/share/gnome/gnome-shell/extensions/myna-shell /usr/share/gnome/gnome-shell/extensions/myna-shell@canonical.com
F=myna-shot/$(basename "$E2E_FUNASR_SNAP")
assert_on "FunASR, its model, myna-text and myna-translation (zh to en) are installed and connected" \
    "sudo snap install --dangerous $F myna-shot/$(basename "${E2E_FUNASR_COMP:-x}") &&
     sudo snap install --dangerous myna-shot/myna-text.snap &&
     sudo snap install --dangerous myna-shot/myna-translation.snap myna-shot/myna-translation+model-translate-zh-hans-en.comp &&
     for s in myna-funasr myna-text myna-translation; do sudo snap connect myna:backend \$s:provider; done; sudo snap connect myna-text:hardware-observe; true"
assert_soon "the daemon is up" "$LIB && wait_until 60 dictation_state_is idle"
on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
gnome_relogin
assert_on "the setup (Translate to English, no language) is stored and on" \
    "$EDIT add '$GRAPH' set enabled-caption-graphs \"['cap-zh']\" set captions-opacity 1.0"
assert_on "a null sink" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null"
sleep 5
# the box is watched from before the first sound
on "(python3 -I myna-shot/caption-changes.py 60 myna-shot/out/changes-draft.json > myna-shot/out/changes-draft.txt 2>&1 &) ; sleep 2;
    systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/zh.wav" >/dev/null 2>&1
sleep 64
on 'cat myna-shot/out/changes-draft.txt; systemctl --user stop corker; true' 2>&1
assert_on "English shows within ${FIRST_ENGLISH_WITHIN} s of the first Chinese draft, is never ${LONGEST_WITHOUT_ENGLISH} s stale and no notice shows" \
    "python3 -I myna-shot/caption-first-english.py myna-shot/out/changes-draft.json $FIRST_ENGLISH_WITHIN $LONGEST_WITHOUT_ENGLISH > myna-shot/out/first-english.txt; rc=\$?; cat myna-shot/out/first-english.txt; exit \$rc"
suite_status
