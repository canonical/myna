#!/usr/bin/env bash
# snapshot: rig
# desktops: gnome
# shard: 2
# requires: E2E_MYNA_DEB
# The captions overlay on a real GNOME session, from the stored setup to the
# pixels, on the real models: what a person sees when a captions setup's
# File output is refused, when a second translation language installs under
# running captions, and while the font changes.
#
#   1. a captions setup (Firefox, Parakeet, Translate to Spanish, on screen
#      and Save to captions.txt) is stored with a file nobody granted the
#      daemon: its Captions property says the file is not saved, in `save`
#      and in `notice`, and the shell overlay shows it above the words once
#   2. the file granted through the document portal, as Settings does when
#      it is picked: the notice goes, and the file holds the words with no
#      empty line
#   3. a second language installs while the captions run: the words show as
#      heard with a notice saying a step is not answering, once
#   4. the font changes under running captions: each size photographed in
#      the real session as it changes and once settled, for a person to look
#      at, neither with a second copy of the words
#   5. Turn Off in the box, pressed by its accessible name: the setup's
#      stored switch goes off and no other, the box says so and goes, a new
#      sound shows no box, and a restarted daemon shows none either
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=captions-overlay
export SUITE_NAME
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
CAPFILE='$HOME/Documents/captions.txt'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
# Spanish only: the clip is English, so these show the Translate step ran.
WORDS='arrugas|ojos|diablo|cartas|frente'

step() { echo "-- $1. $2"; }
captions_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data"; }
caption_is() { echo "$(captions_json) | jq -r '.captions[0].$1 // \"\"' | grep -qiE '$2'"; }
# shellcheck disable=SC2016 # expands in the VM
slowpoll() { printf 'end=$(($(date +%%s) + 300)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
evidence() {
    on "cd myna-shot/out
        $(captions_json) > captions-$1.json 2>&1
        snap connections myna > connections-$1.txt 2>&1
        cp \$(eval echo $STORE) keyfile-$1.txt 2>/dev/null
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
}
burst() { # name count: session photographs, one after the other
    local i
    for i in $(seq -w 1 "$2"); do
        session_shot "$1-$i" >/dev/null 2>&1
        on "$(captions_json) | jq -c '.captions[] | {text, stable, notice, save}' > myna-shot/out/shots/$SUITE_NAME/$1-$i.json" >/dev/null 2>&1
    done
}

CAPTIONS_GRAPH='{"id":"cap-es","name":"Caption a video or call","kind":"captions","preset":"captions-call","source":{"kind":"app","name":"Firefox"},"model":{"provider":"myna-parakeet"},"steps":[{"task":"text.translate","on":true,"params":{"to":"es"}}],"outputs":[{"sink":{"kind":"captions"}},{"sink":{"kind":"file","path":"captions.txt"}}]}'

step 0 "the rig: the deb, a translation pair, a player named Firefox"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
PROXY=$(apt_proxy)
assert_on "the myna-config deb installs with its dependencies" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb && dpkg -s myna-config | grep -q '^Status: install ok installed'"
on 'mkdir -p myna-shot/out Documents'
lxc file push --uid 1000 --gid 1000 "$(dirname "$0")/../../tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "myna-translation and the English to Spanish pair are installed and connected" \
    "sudo snap install myna-translation $BACKEND_CHANNEL_OPT && sudo snap install myna-translation+model-translate-en-es $BACKEND_CHANNEL_OPT && sudo snap connect myna:backend myna-translation:provider"
assert_soon "the daemon is up" "$LIB && wait_until 30 dictation_state_is idle"
assert_on "a null sink and an app named Firefox playing the clip into it" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null &&
     systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/speech.wav"

echo "-- gnome_relogin: the shell scans the extension"
on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
gnome_relogin
on 'systemctl --user restart corker' >/dev/null 2>&1
echo "extension state: $(extension_state)"
if [ "$(extension_state)" = 1 ]; then echo "PASS: the extension is active"; else echo "FAIL: the extension is active"; FAILED=1; fi

step 1 "a setup whose file is refused says so"
assert_on "the setup is stored, switched on, in a red box" \
    "$EDIT add '$CAPTIONS_GRAPH' set enabled-caption-graphs \"['cap-es']\" set captions-tint \"'#e11d28'\" set captions-opacity 1.0"
on 'mkdir -p myna-shot/out/shots/captions-overlay'
burst refused 4
assert_soon "the caption has Spanish words" "$(caption_is text "$WORDS")"
on "$(captions_json) > myna-shot/out/captions-first.json" >/dev/null 2>&1
assert_on "the caption names its source and stream" \
    "$(caption_is source '^Firefox$') && $(caption_is stream '.')"
assert_soon "the caption says the file is not saved, in notice" "$(caption_is notice 'Not saved')"
# The words since the last translated draft show as heard until the steps
# answer, so the first caption with Spanish may still end in English.
assert_soon "and none of the English ones the model heard, once the steps caught up" \
    "! $(caption_is text 'wrinkles|devil|letters|brow')"
assert_on "and alone in save, with no second copy in message" \
    "$(caption_is save 'Not saved: Myna is not allowed to write to captions.txt') && ! $(caption_is message 'Not saved')"
evidence refused
burst refused-b 6

step 2 "the file granted: the notice goes and the file has no empty line"
GRANTED_GRAPH=${CAPTIONS_GRAPH/'"path":"captions.txt"'/'"path":"/home/ubuntu/Documents/captions.txt","grant":"@GRANT@"'}
assert_on "the file is shared with the daemon and the setup names it" \
    "$EDIT add \"\$(python3 myna-shot/grant-file.py $CAPFILE '$GRANTED_GRAPH')\""
assert_soon "the caption no longer says the file is not saved" "! $(caption_is save 'Not saved')"
assert_on "the file has the words" \
    "end=\$((\$(date +%s) + 120)); until grep -qiE '$WORDS' $CAPFILE 2>/dev/null; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 1; done"
assert_on "and no empty line" "! grep -q '^\$' $CAPFILE && [ \"\$(head -c1 $CAPFILE | od -An -c | tr -d ' ')\" != '\\\\n' ]"
# A line is written when a sentence ends or the session does, so the file is
# compared once the source is quiet.
assert_on "Firefox pauses" 'systemctl --user kill -s USR1 corker'
assert_soon "the caption waits for Firefox" "$(caption_is message '^Waiting for Firefox to play\.$')"
assert_soon "the file holds the translated text the daemon published" \
    "$(captions_json) | python3 myna-shot/captions-vs-file.py --part $CAPFILE"
assert_on "Firefox plays again" 'systemctl --user kill -s USR2 corker'
assert_soon "the caption listens again" "$(caption_is status 'listening')"
on "cp $CAPFILE myna-shot/out/captions.txt" >/dev/null 2>&1
burst saved 3

step 3a "the translation provider stops answering under the running captions"
on 'sudo snap stop myna-translation' >/dev/null 2>&1
assert_soon "the caption says a step is not answering" "$(caption_is notice 'not answering')"
burst outage 3
on 'sudo snap start myna-translation' >/dev/null 2>&1
assert_soon "the notice goes once the provider answers again" "! $(caption_is notice 'not answering')"

step 3 "a second language installs under the running captions"
on "( sudo snap install myna-translation+model-translate-en-fr $BACKEND_CHANNEL_OPT > myna-shot/out/install-fr.log 2>&1 & )" >/dev/null 2>&1
burst install 12
on 'cat myna-shot/out/install-fr.log' 2>/dev/null
assert_soon "the English to French pair is installed" 'snap components myna-translation | grep -q en-fr'
evidence installed

step 4 "the font changes under running captions"
for font in "Ubuntu Sans Medium 32" "Ubuntu Sans Medium 20" "Ubuntu Sans Medium 26"; do
    on "$EDIT set captions-font \"'$font'\"" >/dev/null 2>&1
    burst "font-${font##* }-changing" 1
    sleep 3
    burst "font-${font##* }-settled" 1
done
evidence final

step 5 "Turn Off in the box switches the setup off for good"
assert_on "a second setup is on, to stay on" \
    "$EDIT add '${CAPTIONS_GRAPH//cap-es/cap-other}' set enabled-caption-graphs \"['cap-es','cap-other']\""
assert_soon "the caption shows words" "$(caption_is text '.')"
session_shot turn-off-before >/dev/null 2>&1
assert_on "Turn Off is pressed by its name" "myna-shot/press-by-name.sh 'Turn Off' myna-shot/out/shots/${SUITE_NAME:-session}/turn-off-before.png"
session_shot turn-off-farewell >/dev/null 2>&1
assert_soon "the stored switch is off for that setup and not the other" \
    "grep '^enabled-caption-graphs=' $STORE | grep -q cap-other && ! grep '^enabled-caption-graphs=' $STORE | grep -q cap-es"
assert_soon "the daemon no longer lists it" "! $(captions_json) | jq -e '.captions[] | select(.id == \"cap-es\")'"
sleep 8
session_shot turn-off-gone >/dev/null 2>&1
on 'systemctl --user stop corker; sleep 3; systemd-run --user --quiet --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/speech.wav' >/dev/null 2>&1
sleep 12
assert_on "another sound brings no caption for it" "! $(captions_json) | jq -e '.captions[] | select(.id == \"cap-es\")'"
session_shot turn-off-another-sound >/dev/null 2>&1
on 'systemctl --user restart snap.myna.myna.service' >/dev/null 2>&1
assert_soon "the daemon is back" "$LIB && wait_until 30 dictation_state_is idle"
sleep 12
assert_on "a restarted daemon lists no caption for it, and the switch stays off" \
    "! $(captions_json) | jq -e '.captions[] | select(.id == \"cap-es\")' && ! grep '^enabled-caption-graphs=' $STORE | grep -q cap-es"
session_shot turn-off-restarted >/dev/null 2>&1
evidence turned-off
on 'systemctl --user stop corker; true' >/dev/null 2>&1
suite_status
