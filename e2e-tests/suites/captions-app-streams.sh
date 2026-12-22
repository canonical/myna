#!/usr/bin/env bash
# snapshot: rig
# desktops: gnome
# shard: 14
# requires: E2E_MYNA_SNAP
# Captions follow every output stream of an app, not the first one: a browser
# keeps a stream per tab, and the tab that plays is rarely the oldest.
#
#   1. two streams of one app named Firefox, the silent one opened first and
#      the one with speech second: the captions show the speech
#   2. a stream still plays while one is paused; with both paused the caption
#      waits for Firefox, and listens again when the speaking one plays
#   3. the silent stream closes: the captions go on; the speaking one closes
#      too: the caption waits for Firefox
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=captions-app-streams
export SUITE_NAME
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
# English words of the clip.
WORDS='wrinkles|devil|letters|brow|forehead|eyes|cards'
GRAPH='{"id":"cap-en","name":"Caption Firefox","kind":"captions","source":{"kind":"app","name":"Firefox"},"model":{"provider":"myna-parakeet"},"steps":[],"outputs":[{"sink":{"kind":"captions"}}]}'

step() { echo "-- $1. $2"; }
captions_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data"; }
status_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation CaptionStatus | jq -r .data"; }
caption_is() { echo "$(captions_json) | jq -r '.captions[0].$1 // \"\"' | grep -qiE '$2'"; }
evidence() {
    on "cd myna-shot/out
        $(captions_json) > captions-$1.json 2>&1
        $(status_json) > status-$1.json 2>&1
        { pw-dump | jq -r '.[] | select(.type==\"PipeWire:Interface:Node\") | [.id, .info.state, .info.props[\"application.name\"], .info.props[\"node.name\"], .info.props[\"media.class\"]] | @tsv'; echo ---; pw-link -l; } > graph-$1.txt 2>&1
        true" >/dev/null 2>&1
}

step 0 "the rig: a null sink, a silent clip, a speech clip"
on 'mkdir -p myna-shot/out' >/dev/null 2>&1
lxc file push --uid 1000 --gid 1000 "$(dirname "$0")/../../tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "a silent clip of the same format" \
    "python3 -I -c \"import wave; w=wave.open('myna-shot/speech.wav'); p=w.getparams(); o=wave.open('myna-shot/silence.wav','wb'); o.setparams(p); o.writeframes(bytes(w.getnframes()*p.sampwidth*p.nchannels))\""
assert_soon "the daemon is up" "$LIB && wait_until 60 dictation_state_is idle"
assert_on "a null sink" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null"

step 1 "the silent stream opened first, the speech second: the captions show the speech"
assert_on "the setup is stored and switched on" "$EDIT add '$GRAPH' set enabled-caption-graphs \"['cap-en']\""
assert_on "a stream of Firefox playing silence" \
    "systemd-run --user --unit=tab-silent python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/silence.wav"
sleep 4
assert_on "a second stream of Firefox playing the clip" \
    "systemd-run --user --unit=tab-speech python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/speech.wav"
assert_soon "the caption has the clip's words" "$(caption_is text "$WORDS")"
assert_on "and it names Firefox" "$(caption_is source '^Firefox$')"
assert_on "and both streams are linked to the capture" \
    "[ \$(pw-link -l | grep -c 'myna-captions') -ge 2 ]"
evidence both

step 2 "the speaking stream pauses and plays again"
assert_on "the speaking tab pauses, the silent one still plays" 'systemctl --user kill -s USR1 tab-speech'
sleep 3
assert_on "the caption does not wait: a stream of Firefox still flows" "! $(caption_is message '^Waiting for Firefox')"
assert_on "the silent tab pauses too" 'systemctl --user kill -s USR1 tab-silent'
assert_soon "the caption waits for Firefox" "$(caption_is message '^Waiting for Firefox to play\.$')"
evidence paused
assert_on "the speaking tab plays again" 'systemctl --user kill -s USR2 tab-speech'
assert_soon "the caption listens again" "$(caption_is status 'listening')"

step 3 "one stream closes, then the other"
assert_on "the silent tab closes" 'systemctl --user stop tab-silent'
sleep 3
assert_soon "the caption still listens" "$(caption_is status 'listening')"
assert_soon "and has words" "$(caption_is text '[A-Za-z]{3,}')"
evidence silent-closed
assert_on "the speaking tab closes" 'systemctl --user stop tab-speech'
assert_soon "the caption waits for Firefox" "$(caption_is message '^Waiting for Firefox to play\.$')"
evidence all-closed
suite_status
