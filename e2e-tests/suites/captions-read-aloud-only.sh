#!/usr/bin/env bash
# snapshot: translation
# desktops: gnome
# shard: 28
# requires: E2E_MYNA_SNAP
# A captions setup whose only output is Read aloud, on continuous English
# speech, translated to Spanish: no overlay, the Spanish voice starts within
# seconds of a sentence ending and keeps up for three minutes.
#
#   1. myna-piper with a Spanish voice, the English to Spanish pair, a player
#      named Firefox, a setup with Read aloud as its one output
#   2. the caption asks for no overlay, and the voice begins
#   3. three minutes on: no sentence waited long for its turn and the voice
#      never gave up
#   4. Firefox pauses: the voice goes quiet soon after, so it was never
#      minutes behind
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=captions-read-aloud-only
export SUITE_NAME
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
STREAM='pw-dump | jq -e ".[] | select(.info.props[\"node.name\"] == \"myna-speech\" and .info.state == \"running\")"'
GRAPH='{"id":"cap-es","name":"Read aloud","kind":"captions","source":{"kind":"app","name":"Firefox"},"model":{"provider":"myna-parakeet"},"steps":[{"task":"text.translate","on":true,"params":{"to":"es"}}],"voice":"es_ES-davefx-medium","outputs":[{"sink":{"kind":"speak"}}]}'
# The longest a sentence may wait for its turn (the reader gives up at 30 s),
# and for the first one to start. Dense speech makes the voice trail the
# speaker by 10 to 20 s in its busy stretches and catch up in the others.
LONGEST_WAIT_MS=25000
FIRST_VOICE_S=30
LISTEN_S=180

silent_within() { echo "end=\$((\$(date +%s) + $1)); while $STREAM >/dev/null 2>&1; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 0.5; done"; }
step() { echo "-- $1. $2"; }
# Property PROP of the daemon, its JSON text.
property() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation $1 | jq -r .data"; }
# How every setup is doing (Settings reads it), and the feed the overlays read.
captions_json() { property CaptionStatus; }
step 0 "the rig: a voice, a Spanish pair, a player named Firefox"
if install_voices voice-es-es-davefx; then
    echo "PASS: myna-piper and a Spanish voice are installed"
else
    echo "FAIL: myna-piper and a Spanish voice are installed"; FAILED=1
fi
assert_on "myna-translation and the English to Spanish pair are installed and connected" \
    "sudo snap install myna-translation $BACKEND_CHANNEL_OPT && sudo snap install myna-translation+model-translate-en-es $BACKEND_CHANNEL_OPT && sudo snap connect myna:backend myna-translation:provider && systemctl --user restart snap.myna.myna.service"
on 'mkdir -p myna-shot/out/shots/captions-read-aloud' >/dev/null 2>&1
lxc file push --uid 1000 --gid 1000 "$(dirname "$0")/../../tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
lxc exec "$VM" -- mkdir -p /usr/share/gnome/gnome-shell/extensions
lxc file push -r "$(dirname "$0")/../../extensions/myna-shell" "$VM/usr/share/gnome/gnome-shell/extensions/" >/dev/null 2>&1
lxc exec "$VM" -- mv /usr/share/gnome/gnome-shell/extensions/myna-shell /usr/share/gnome/gnome-shell/extensions/myna-shell@canonical.com
assert_soon "the daemon is up" "$LIB && wait_until 60 dictation_state_is idle"
on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
gnome_relogin
assert_on "a null sink" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null"

step 1 "a setup that only reads aloud"
assert_on "the setup is stored and switched on" \
    "$EDIT add '$GRAPH' set enabled-caption-graphs \"['cap-es']\""
SINCE=$(on 'date "+%F %T"')
START=$(on 'date +%s')
on "systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/speech.wav" >/dev/null 2>&1

step 2 "no overlay, and the voice starts within seconds"
assert_soon "the caption is there and asks for no overlay" \
    "$(captions_json) | jq -e '.captions[0].overlay == false'"
assert_on "the feed the overlays read has no entry for it, whatever overlay is running" \
    "$(property Captions) | jq -e '.captions | length == 0'"
assert_on "Myna's read-aloud stream plays within ${FIRST_VOICE_S} s of the video starting" \
    "end=\$((\$(date +%s) + $FIRST_VOICE_S)); until $STREAM >/dev/null 2>&1; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 0.2; done"
on "echo \$((\$(date +%s) - $START)) > myna-shot/out/first-voice-s" >/dev/null 2>&1
echo "note: the voice began $(on 'cat myna-shot/out/first-voice-s') s after the video started"
session_shot spoken >/dev/null 2>&1
assert_soon "the voice snap read Spanish with the chosen voice" "$(voice_read es_ES-davefx-medium)"

step 3 "three minutes on it has kept up"
on "sleep $LISTEN_S" >/dev/null 2>&1
session_shot later >/dev/null 2>&1
JOURNAL='journalctl --user -u snap.myna.myna.service --no-pager --since "'$SINCE'"'
on "$JOURNAL > myna-shot/out/daemon.log 2>&1; sudo journalctl -u snap.myna-piper.server.service --no-pager > myna-shot/out/piper.log; $(captions_json) > myna-shot/out/captions.json; true" >/dev/null 2>&1
on "grep -o 'read aloud: [0-9]* chars waited [0-9]* ms' myna-shot/out/daemon.log | awk '{print \$6}' | sort -n | tail -3 | tr '\n' ' '" | sed 's/^/note: the longest waits for a turn, ms: /'
assert_on "at least 15 sentences were read" \
    "[ \$(grep -c 'read aloud: [0-9]* chars waited' myna-shot/out/daemon.log) -ge 15 ]"
assert_on "no sentence waited more than $((LONGEST_WAIT_MS / 1000)) s for its turn" \
    "! grep -o 'read aloud: [0-9]* chars waited [0-9]* ms' myna-shot/out/daemon.log | awk '\$6 > $LONGEST_WAIT_MS {bad=1} END {exit !bad}'"
on "grep -o ', at [0-9.]*x' myna-shot/out/daemon.log | tr -d ', atx' | sort -n | tail -1" | sed 's/^/note: the fastest it read, times the voice pace: /'
assert_on "the voice read faster while it trailed the speaker" \
    "grep -q ', at 1\\.[1-9][0-9]*x' myna-shot/out/daemon.log"
assert_on "the voice never gave up" "! grep -q 'read aloud stopped' myna-shot/out/daemon.log"
assert_on "the caption never said the voice gave up" "! $(captions_json) | jq -e '.captions[0].notice | test(\"cannot keep up\")'"

step 4 "it never lags: when the video pauses the voice stops"
assert_on "Firefox pauses" 'systemctl --user kill -s USR1 corker'
assert_on "the voice is quiet within 40 s of the pause" "$(silent_within 40)"
on 'systemctl --user stop corker; true' >/dev/null 2>&1
suite_status
