#!/usr/bin/env bash
# snapshot: rig
# requires: E2E_MYNA_DEB
# Three Settings choices that used to do something other than what they say,
# on the installed snap and deb in a real GNOME session, on the real models.
#
#   1. a model picked on one dictation setup names it on that setup only:
#      B runs Whisper, A follows Myna's Parakeet, and each types with its own
#   2. with the shell extension installed and off, the clipboard output is
#      greyed with Turn On; the button enables it, and copying works
#   3. a captions setup whose File output the sandbox refuses says so on its
#      row and offers Allow Access, after which the file is saved
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=choices
export SUITE_NAME
S=shots/choices
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
DOCS='$HOME/Documents/Myna'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
PARAKEET='myna-parakeet:provider'
WHISPER='myna-whisper:provider'
DICTATIONS="snap connections myna | grep -q 'personal-files.*myna:dictations.*:personal-files'"
ALLOW='Allow Access to Documents/Myna'
WORDS='carrie|letters|devil|wrinkles|get away|brow'
WHISPER_RUNS="sudo journalctl -u snap.myna-whisper.server.service --no-pager | grep -c 'Processing audio'"

dict() { on "$LIB; $1"; }
assert_dict() {
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
connected() { echo "snap connections myna | grep -q 'myna:backend.*$1'"; }
captions_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data"; }
caption_is() { echo "$(captions_json) | jq -r '.captions[0].$1 // \"\"' | grep -qiE '$2'"; }
# shellcheck disable=SC2016 # expands in the VM
slowpoll() { printf 'sh:end=$(($(date +%%s) + 300)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
evidence() {
    on "cd myna-shot/out
        snap connections myna > connections-$1.txt 2>&1
        cp \$(eval echo $STORE) keyfile-$1.txt 2>/dev/null
        $(captions_json) > captions-$1.json 2>&1
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
}
dictate() {
    assert_dict "the field is cleared" 'field_clear'
    assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
    dict dictation_toggle
    assert_dict "recording" 'wait_until 20 dictation_state_is recording'
    assert_dict "the daemon hears the clip" 'wait_until 20 dictation_hears_audio'
    sleep 12
    dict dictation_toggle
    assert_dict "idle after the stop" 'wait_until 60 dictation_state_is idle'
}

step 0 "the rig: the deb, a fresh GNOME login with the extension installed and off"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
PROXY=$(apt_proxy)
assert_on "the myna-config deb installs with its dependencies" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb && dpkg -s myna-config | grep -q '^Status: install ok installed'"
on 'mkdir -p myna-shot/out Documents'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "precondition: the extension is not enabled" \
    "! gsettings get org.gnome.shell enabled-extensions | grep -q myna-shell"
assert_on "precondition: Parakeet is connected, Whisper installed and not" \
    "$(connected "$PARAKEET") && snap list myna-whisper && ! $(connected "$WHISPER")"
assert_on "precondition: the dictations plug is not connected" "! $DICTATIONS"
gnome_relogin
echo "extension state after the login: $(extension_state) (1 would be active)"
if [ "$(extension_state)" != 1 ]; then echo "PASS: the extension is installed and not running"; else echo "FAIL: the extension is not running"; FAILED=1; fi
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_soon "the daemon is up" "$LIB && dictation_state_is idle"
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'

step 1 "a model picked on one dictation setup names it on that setup only"
shot --polkit allow --monitor "choices-model-$REL" \
    waitfor:Diagnostics "tab:Dictation" "click:Advanced" "waitfor:Add Setup" shot:$S/01-advanced.png \
    "click:speech model" "waitfor:Same as everyone" shot:$S/02-menu-before.png \
    "popclick:Parakeet@$RADIO" "$(poll "grep -o '\"id\":\"just-my-words\"[^]]*' $STORE | grep -q 'myna-parakeet'")" wait:3 \
    "click:speech model" "waitfor:Same as everyone" shot:$S/02b-menu-parakeet-named.png \
    "popclick:Whisper@$RADIO" \
    "$(poll "$(connected "$WHISPER")")" wait:3 shot:$S/03-after-pick.png \
    || { echo "picking Whisper on one setup failed" >&2; FAILED=1; }
assert_on "Whisper is connected beside Parakeet" "$(connected "$WHISPER") && $(connected "$PARAKEET")"
assert_on "nothing moved Myna's own model to Whisper" "! grep -q \"^speech-model='myna-whisper'\" $STORE"
assert_on "exactly one setup names Whisper" \
    "[ \$(grep -o '\"snap\":\"myna-whisper\"' $STORE | wc -l) = 1 ]"
assert_on "the setup that was picked on is Nothing" \
    "grep -o '\"id\":\"just-my-words\"[^]]*' $STORE | grep -q 'myna-whisper'"
assert_on "Clean and tidy names no model" \
    "! grep -o '\"id\":\"clean-and-tidy\"[^]]*' $STORE | grep -q '\"model\":{\"snap\"'"
assert_soon "the daemon is back and idle" "$LIB && dictation_state_is idle"
before=$(on "$WHISPER_RUNS" 2>/dev/null | head -1)
assert_on "Nothing (Whisper) is the active setup" "$EDIT set active-dictation-graph \"'just-my-words'\""
dictate
assert_dict "setup B types its words" "words() { field_get plain | grep -qiE '$WORDS'; }; wait_until 45 words"
assert_on "Whisper transcribed B's dictation" "[ \$($WHISPER_RUNS) -gt ${before:-0} ]"
after=$(on "$WHISPER_RUNS" 2>/dev/null | head -1)
assert_on "Clean and tidy (Parakeet) is the active setup" "$EDIT set active-dictation-graph \"'clean-and-tidy'\""
dictate
assert_dict "setup A types its words" "words() { field_get plain | grep -qiE '$WORDS'; }; wait_until 45 words"
assert_on "Whisper did not transcribe A's dictation" "[ \$($WHISPER_RUNS) = ${after:-0} ]"
evidence models

step 2 "the extension is off: the clipboard output offers Turn On"
shot --monitor "choices-clipboard-$REL" \
    waitfor:Diagnostics "tab:Dictation" "click:Advanced" "waitfor:Add an output to Nothing" \
    "click:Add an output to Nothing" wait:2 shot:$S/03b-add-output.png dump "waitfor:Copy to the clipboard" "waitfor:Turn On" shot:$S/04-turn-on.png \
    || { echo "the greyed clipboard row did not offer Turn On" >&2; FAILED=1; }
shot --monitor "choices-clipboard-turn-on-$REL" \
    waitfor:Diagnostics "tab:Dictation" "click:Advanced" "waitfor:Add an output to Nothing" \
    "click:Add an output to Nothing" "waitfor:Turn On" \
    "popclick:Turn On@$BTN" wait:4 shot:$S/05a-after-click.png "$(poll "gdbus call --session -d org.gnome.Shell.Extensions -o /org/gnome/Shell/Extensions -m org.gnome.Shell.Extensions.GetExtensionInfo myna-shell@canonical.com | grep -q \"'state': <1.0>\"")" \
    wait:2 shot:$S/05-turned-on.png \
    || { echo "Turn On did not start the extension" >&2; FAILED=1; }
echo "extension state after Turn On: $(extension_state)"
if [ "$(extension_state)" = 1 ]; then echo "PASS: the extension is active"; else echo "FAIL: the extension is active"; FAILED=1; fi
assert_on "the extension is listed as enabled" "gsettings get org.gnome.shell enabled-extensions | grep -q myna-shell"
shot --monitor "choices-clipboard-pick-$REL" \
    waitfor:Diagnostics "tab:Dictation" "click:Advanced" "waitfor:Add an output to Nothing" \
    "click:Add an output to Nothing" "waitfor:Copy to the clipboard" "gone:Turn On" shot:$S/06-live.png \
    "popclick:Copy to the clipboard@$BTN" "$(poll "grep -q '\"sink\":{\"kind\":\"clipboard\"}' $STORE")" \
    || { echo "the clipboard output could not be chosen after Turn On" >&2; FAILED=1; }
assert_on "the clipboard output is stored" "grep -q '\"sink\":{\"kind\":\"clipboard\"}' $STORE"
assert_on "Nothing, which has the output, is the active setup" "$EDIT set active-dictation-graph \"'just-my-words'\""
dictate
assert_dict "the field is cleared, then pasted into" 'field_clear && field_focus other && field_focus plain && key ctrl+v'
assert_dict "the clipboard holds the dictation" "words() { field_get plain | grep -qiE '$WORDS'; }; wait_until 45 words"
evidence clipboard

step 3 "a captions File output the sandbox refuses says so, and Allow Access fixes it"
assert_on "a null sink and an app named Firefox playing the clip into it" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null &&
     systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/speech.wav"
CAPTIONS_GRAPH='{"id":"cap-file","name":"Caption a video or call","kind":"captions","preset":"captions-call","source":{"kind":"app","name":"Firefox"},"model":{"snap":"myna-parakeet"},"steps":[],"outputs":[{"sink":{"kind":"captions"}},{"sink":{"kind":"file","path":"captions.txt"}}]}'
assert_on "the setup is stored and switched on" \
    "$EDIT add '$CAPTIONS_GRAPH' set enabled-caption-graphs \"['cap-file']\""
assert_soon "the daemon says the file is not saved" "$(caption_is save 'Not saved')"
shot --polkit allow --monitor "choices-captions-$REL" \
    waitfor:Diagnostics "tab:Captions" "waitfor:Not saved" "waitfor:$ALLOW" shot:$S/07-refused.png \
    "click:$ALLOW@$BTN" "$(poll "$DICTATIONS")" wait:3 shot:$S/08-allowed.png \
    || { echo "the captions row did not offer Allow Access, or it did not grant" >&2; FAILED=1; }
assert_on "the grant connected the dictations plug" "$DICTATIONS"
assert_soon "the daemon no longer says the file is not saved" "! $(caption_is save 'Not saved')"
assert_on "the file holds the clip's words" \
    "end=\$((\$(date +%s) + 180)); until grep -qiE '$WORDS' $DOCS/captions.txt 2>/dev/null; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 1; done"
on "cp $DOCS/captions.txt myna-shot/out/captions.txt" >/dev/null 2>&1
evidence captions
on 'systemctl --user stop corker; true' >/dev/null 2>&1
suite_status
