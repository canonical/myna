#!/usr/bin/env bash
# snapshot: translation
# desktops: gnome
# shard: 11
# requires: E2E_MYNA_SNAP
# A captions setup that reads its captions aloud, on the real models: the
# video is English, the setup translates to Spanish, shows the Spanish and
# speaks it in a myna-piper Spanish voice, and never falls behind.
#
#   1. myna-piper with a Spanish voice, the English to Spanish pair, a player
#      named Firefox, the setup (on screen and Read aloud, voice chosen)
#   2. the caption has Spanish words, Myna's read-aloud stream runs and the
#      voice snap read Spanish with the chosen voice
#   3. Firefox pauses: the voice goes quiet soon after, so it was never
#      minutes behind, and the caption never said it gave up
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=captions-read-aloud
export SUITE_NAME
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
# Spanish only: the clip is English, so these show the Translate step ran.
WORDS='arrugas|ojos|diablo|cartas|frente'
# Myna's read-aloud stream, playing.
STREAM='pw-dump | jq -e ".[] | select(.info.props[\"node.name\"] == \"myna-speech\" and .info.state == \"running\")"'
GRAPH='{"id":"cap-es","name":"Caption and read aloud","kind":"captions","source":{"kind":"app","name":"Firefox"},"model":{"provider":"myna-parakeet"},"steps":[{"task":"text.translate","on":true,"params":{"to":"es"}}],"voice":"es_ES-davefx-medium","outputs":[{"sink":{"kind":"captions"}},{"sink":{"kind":"speak"}}]}'

step() { echo "-- $1. $2"; }
captions_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data"; }
caption_is() { echo "$(captions_json) | jq -r '.captions[0].$1 // \"\"' | grep -qiE '$2'"; }
speaks_within() { echo "end=\$((\$(date +%s) + $1)); until $STREAM >/dev/null 2>&1; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 0.2; done"; }
silent_within() { echo "end=\$((\$(date +%s) + $1)); while $STREAM >/dev/null 2>&1; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 0.5; done"; }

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

step 1 "the setup reads its captions aloud"
assert_on "the setup is stored and switched on" \
    "$EDIT add '$GRAPH' set enabled-caption-graphs \"['cap-es']\" set captions-opacity 1.0"
SINCE=$(on 'date "+%F %T"')
on "systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/speech.wav" >/dev/null 2>&1

step 2 "Spanish on screen and in the voice"
assert_soon "the caption has Spanish words" "$(caption_is text "$WORDS")"
assert_on "Myna's read-aloud stream plays" "$(speaks_within 90)"
session_shot spoken >/dev/null 2>&1
assert_soon "the voice snap read Spanish with the chosen voice" "$(voice_read es_ES-davefx-medium)"
assert_on "the caption still names Firefox as its source" "$(caption_is source '^Firefox$')"

step 3 "it never lags: when the video pauses the voice stops"
assert_on "Firefox pauses" 'systemctl --user kill -s USR1 corker'
assert_on "the voice is quiet within 40 s of the pause" "$(silent_within 40)"
assert_on "the caption never said the voice gave up" "! $(caption_is notice 'cannot keep up')"
on "journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > myna-shot/out/daemon.log 2>&1; sudo journalctl -u snap.myna-piper.server.service --no-pager > myna-shot/out/piper.log; $(captions_json) > myna-shot/out/captions.json; true" >/dev/null 2>&1
on 'systemctl --user stop corker; true' >/dev/null 2>&1
suite_status
