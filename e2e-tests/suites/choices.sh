#!/usr/bin/env bash
# snapshot: rig
# shard: 2
# requires: E2E_MYNA_DEB
# Three Settings choices that used to do something other than what they say,
# on the installed snap and deb in a real desktop session, on the real models.
# Step 2's extension part is GNOME's; Xfce's clipboard owner is the HUD, so
# there the output needs no Turn On, and Plasma has none (see step 2).
#
#   1. a model picked on one dictation setup names it on that setup only:
#      B runs Whisper, A follows Myna's Parakeet, and each types with its own
#   2. with the shell extension installed and off, the clipboard output is
#      greyed with Turn On Copying; the button enables it, and copying works
#      (where the session mode turns Ubuntu's copy on, as on stonking, ours
#      runs over it from the login and no Turn On is needed)
#   3. a file setup whose one output is the clipboard: a transcribed
#      recording is copied, says so, and writes no text file
#      (2 and 3 are GNOME's and Xfce's: Plasma has no clipboard owner, so
#      there the suite checks that the output is greyed, with its reason)
#   4. a dictation setup that names a microphone records from that one, not
#      from the system default (which is made silent here, with a control)
#
# Choices Settings offers that this suite does not pick, and where each is
# proved: Steps, the three outputs at once, a file setup's steps and Whisper
# (choices-steps); the Dictation and Record
# Shortcuts and the File and Read aloud outputs (triggers, read-aloud); Steps'
# install and removal (processing, step-settings); a file setup's File output
# and its model (setups, transcribe); a captions setup's app, its Captions on
# screen and File outputs and its Translate step (setups, captions-overlay).
# Not proved on a build: Runs on CPU or GPU (no GPU in the VM; task
# e2e-runs-on-gpu-pick-needs-a-gpu-vm).
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=choices
export SUITE_NAME
S=shots/choices
FILE_RESULT='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation FileResult'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
PARAKEET='myna-parakeet:provider'
WHISPER='myna-whisper:provider'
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
# store_state NAME: the store as it is now, with its age, for a failure
# that reads it a moment after something else saw it change.
store_state() { on "cd myna-shot/out; { date +%T.%N; stat -c '%y %s' $STORE; } > store-$1.txt 2>&1; cp $STORE keyfile-$1.txt 2>/dev/null; true" >/dev/null 2>&1; }
# assert_words DESC NAME: the plain field holds some of the clip's words; the
# field as it stood is kept as field-NAME.json, so a miss shows what was typed.
assert_words() {
    assert_dict "$1" "words() { field_get plain | grep -qiE '$CLIP_WORDS'; }; wait_until 45 words"
    on "cp \$HOME/myna-shot/out/field.json \$HOME/myna-shot/out/field-$2.json" >/dev/null 2>&1
}
dictate() {
    assert_dict "the field is cleared" 'field_clear'
    assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
    dict dictation_toggle
    assert_dict "recording" 'dictation_await_recording 20'
    assert_dict "the daemon hears the clip" 'wait_until 20 dictation_hears_audio'
    sleep 12
    dict dictation_toggle
    assert_dict "idle after the stop" 'wait_until 60 dictation_state_is idle'
}

step 0 "the rig: the deb, and on GNOME a fresh login with the extension installed and off"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
PROXY=$(apt_proxy)
assert_on "the myna-config deb installs with its dependencies" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb && dpkg -s myna-config | grep -q '^Status: install ok installed'"
on 'mkdir -p myna-shot/out Documents'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
[ "$DESKTOP" != gnome ] || assert_on "precondition: the extension is not enabled" \
    "! gsettings get org.gnome.shell enabled-extensions | grep -q myna-shell"
assert_on "precondition: Parakeet is connected, Whisper installed and not" \
    "$(connected "$PARAKEET") && snap list myna-whisper && ! $(connected "$WHISPER")"
# Stonking's (and the devel series') session mode turns Ubuntu's own copy of
# the extension on out of the box; the deb's is installed over it (task
# ubuntu-extensions-drop-bundled-myna). Read from the VM, not the series.
MODE_ON=
if [ "$DESKTOP" = gnome ]; then
    ! on 'grep -qs myna-shell@canonical.com /usr/share/gnome-shell/modes/ubuntu.json' || MODE_ON=1
    gnome_relogin
    echo "extension state after the login: $(extension_state) (1 would be active)${MODE_ON:+, on by the session mode}"
    if [ -n "$MODE_ON" ]; then
        if [ "$(extension_state)" = 1 ]; then echo "PASS: the session mode runs the extension"; else echo "FAIL: the session mode runs the extension"; FAILED=1; fi
        assert_on "the running extension is the deb's, not Ubuntu's copy" \
            "ours=\$(dpkg -L myna-config | grep -m1 '/myna-shell@canonical.com\$') && test -n \"\$ours\" &&
             $EXTENSION_INFO | grep -qF \"'path': <'\$ours'>\""
    elif [ "$(extension_state)" != 1 ]; then echo "PASS: the extension is installed and not running"; else echo "FAIL: the extension is not running"; FAILED=1; fi
fi
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_soon "the daemon is up" "$LIB && dictation_state_is idle"
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
# Xfce's clipboard owner is the HUD, which the deb's autostart entry hosts at
# the next login; the session predates the deb.
[ "$DESKTOP" != xubuntu ] || assert_dict "the status indicator that owns the clipboard is up" 'hud_host_start'

step 1 "a model picked on one dictation setup names it on that setup only"
shot --polkit allow --monitor "choices-model-$REL" \
    waitfor:Diagnostics "tab:Dictation" "waitfor:Add Setup" "click:As spoken@list item" \
    "waitfor:Delete Setup" shot:$S/01-setup.png \
    "click:speech model, choose another or open its settings" "waitfor:Same as everyone (" shot:$S/02-menu-before.png \
    "popclick:Whisper@$RADIO" \
    "$(poll "$(connected "$WHISPER")")" wait:3 shot:$S/03-after-pick.png \
    || { echo "picking Whisper on one setup failed" >&2; FAILED=1; }
assert_on "Whisper is connected beside Parakeet" "$(connected "$WHISPER") && $(connected "$PARAKEET")"
assert_on "nothing moved Myna's own model to Whisper" "! grep -q \"^speech-model='myna-whisper'\" $STORE"
assert_on "exactly one setup names Whisper" \
    "[ \$(grep -o '\"provider\":\"myna-whisper\"' $STORE | wc -l) = 1 ]"
assert_on "the setup that was picked on is As spoken" \
    "grep -o '\"id\":\"just-my-words\"[^]]*' $STORE | grep -q 'myna-whisper'"
assert_on "Clean and tidy names no model" \
    "! grep -o '\"id\":\"clean-and-tidy\"[^]]*' $STORE | grep -q '\"provider\":'"
assert_soon "the daemon is back and idle" "$LIB && dictation_state_is idle"
before=$(on "$WHISPER_RUNS" 2>/dev/null | head -1)
assert_on "As spoken (Whisper) is the active setup" "$EDIT set active-dictation-graph \"'just-my-words'\""
dictate
assert_words "setup B types its words" b
assert_on "Whisper transcribed B's dictation" "[ \$($WHISPER_RUNS) -gt ${before:-0} ]"
after=$(on "$WHISPER_RUNS" 2>/dev/null | head -1)
assert_on "Clean and tidy (Parakeet) is the active setup" "$EDIT set active-dictation-graph \"'clean-and-tidy'\""
dictate
assert_words "setup A types its words" a
assert_on "Whisper did not transcribe A's dictation" "[ \$($WHISPER_RUNS) = ${after:-0} ]"
evidence models

# Plasma has no owner for the clipboard (client/.kb/platform-layer.md), so
# Settings greys the output with its reason there; steps 2 and 3 pin that and
# stop, since nothing can be copied.
if [ "$DESKTOP" = kde ]; then
    step 2 "Plasma has no clipboard owner: the output is greyed, with the reason"
    shot --monitor "choices-clipboard-none-$REL" \
        waitfor:Diagnostics "tab:Dictation" "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
        "click:Add Output@toggle button" "waitfor:Copy to the clipboard" "waitfor:Not available on this desktop yet" shot:$S/06-not-here.png \
        || { echo "the clipboard row did not say it is unavailable" >&2; FAILED=1; }
    assert_on "no clipboard output was stored" "! grep -q '\"spec\":\"sink.clipboard\"' $STORE"
else
    if [ "$DESKTOP" != gnome ]; then
        step 2 "no shell extension here: the clipboard output needs no Turn On"
    elif [ -n "$MODE_ON" ]; then
        step 2 "the session mode runs the extension: the clipboard output needs no Turn On"
    else
        step 2 "the extension is off: the clipboard output offers Turn On"
        shot --monitor "choices-clipboard-$REL" \
            waitfor:Diagnostics "tab:Dictation" "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
            "click:Add Output@toggle button" wait:2 shot:$S/03b-add-output.png dump "waitfor:Copy to the clipboard" "waitfor:Turn On Copying" shot:$S/04-turn-on.png \
            || { echo "the greyed clipboard row did not offer Turn On" >&2; FAILED=1; }
        shot --monitor "choices-clipboard-turn-on-$REL" \
            waitfor:Diagnostics "tab:Dictation" "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
            "click:Add Output@toggle button" "waitfor:Turn On Copying" \
            "popclick:Turn On Copying@$BTN" wait:4 shot:$S/05a-after-click.png "$(poll "$EXTENSION_INFO | grep -q \"'state': <1.0>\"")" \
            wait:2 shot:$S/05-turned-on.png \
            || { echo "Turn On did not start the extension" >&2; FAILED=1; }
        echo "extension state after Turn On: $(extension_state)"
        if [ "$(extension_state)" = 1 ]; then echo "PASS: the extension is active"; else echo "FAIL: the extension is active"; FAILED=1; fi
        assert_on "the extension is listed as enabled" "gsettings get org.gnome.shell enabled-extensions | grep -q myna-shell"
    fi
    shot --monitor "choices-clipboard-pick-$REL" \
        waitfor:Diagnostics "tab:Dictation" "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
        "click:Add Output@toggle button" "waitfor:Copy to the clipboard" "gone:Turn On Copying" shot:$S/06-live.png \
        "popclick:Copy to the clipboard@$BTN" "$(poll "grep -q '\"spec\":\"sink.clipboard\"' $STORE")" \
        || { echo "the clipboard output could not be chosen after Turn On" >&2; FAILED=1; }
    store_state pick
    assert_on "the clipboard output is stored" "grep -q '\"spec\":\"sink.clipboard\"' $STORE"
    assert_on "As spoken, which has the output, is the active setup" "$EDIT set active-dictation-graph \"'just-my-words'\""
    dictate
    assert_dict "the field is cleared, then pasted into" 'field_clear && field_focus other && field_focus plain && key ctrl+v'
    assert_words "the clipboard holds the dictation" clipboard
    evidence clipboard

    step 3 "a file setup with the clipboard alone copies and writes no file"
    FILE_GRAPH='{"id":"file-clip","name":"Transcribe to the clipboard","kind":"file","model":{"provider":"myna-parakeet"},"steps":[],"outputs":[{"sink":{"kind":"clipboard"}}]}'
    # Its own words, which nothing dictated above can have left on the clipboard.
    assert_on "espeak-ng is installed" \
        'command -v espeak-ng || { sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq espeak-ng; }'
    assert_on "a recording of its own words" \
        "python3 -I myna-shot/speech-clip.py Documents/clip-only.wav 1 1 'The purple elephant ordered seventeen umbrellas.'"
    assert_dict "the dictations are over" 'wait_until 30 dictation_state_is idle'
    assert_on "a file setup with only the clipboard is stored" "$EDIT add '$FILE_GRAPH'"
    shot --polkit allow --monitor "choices-file-$REL" \
        waitfor:Diagnostics "tab:Transcribe" \
        "sh:./myna-config /home/ubuntu/Documents/clip-only.wav" \
        "$(slowpoll "$FILE_RESULT | grep -q clip-only")" \
        "waitfor:Copied to the clipboard" shot:$S/07-copied.png \
        || { echo "the file was not reported as copied" >&2; FAILED=1; }
    # shellcheck disable=SC2016 # expands in the VM
    assert_on "no text file was written for it" \
        '[ -z "$(find $HOME/Documents -name "clip-only*.txt")" ]'
    assert_dict "the field is cleared, then pasted into" 'field_clear && field_focus other && field_focus plain && key ctrl+v'
    assert_dict "the clipboard holds the transcript" "held() { field_get plain | grep -qiE 'elephant|umbrella'; }; wait_until 20 held"
    evidence file-clipboard
fi

step 4 "a dictation setup that names a microphone records from that one"
NAMED='{"id":"named-mic","name":"Named microphone","kind":"dictation","source":{"kind":"mic","node":"myna-e2e-mic"},"model":{"provider":"myna-parakeet"},"steps":[],"outputs":[{"sink":{"kind":"type"}}]}'
DEFAULT_MIC='{"id":"default-mic","name":"Default microphone","kind":"dictation","model":{"provider":"myna-parakeet"},"steps":[],"outputs":[{"sink":{"kind":"type"}}]}'
# shellcheck disable=SC2016 # expands in the VM
assert_on "a silent microphone is made the system default" \
    'pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=myna-silent-mic media.class=Audio/Source object.linger=true audio.position=[FL FR] node.pause-on-idle=false }" >/dev/null &&
     end=$(($(date +%s) + 20)); id=; while [ -z "$id" ] && [ $(date +%s) -lt $end ]; do id=$(pw-dump | jq -r ".[] | select(.info.props[\"node.name\"] == \"myna-silent-mic\") | .id" | head -1); sleep 1; done;
     [ -n "$id" ] && wpctl set-default "$id" && wpctl inspect @DEFAULT_AUDIO_SOURCE@ | grep -q "node.name = \"myna-silent-mic\""'
assert_on "both setups are stored, the one naming the loud microphone in use" \
    "$EDIT add '$NAMED' && $EDIT add '$DEFAULT_MIC' && $EDIT set active-dictation-graph \"'named-mic'\""
assert_soon "the daemon is up and idle" "$LIB && dictation_state_is idle"
dictate
assert_words "the setup naming the microphone types its words" named-mic
assert_on "the control: the setup on the default microphone is in use" "$EDIT set active-dictation-graph \"'default-mic'\""
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
dict dictation_toggle
assert_dict "recording" 'dictation_await_recording 20'
sleep 12
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 60 dictation_state_is idle'
assert_dict "the silent default microphone typed none of the clip's words" "! field_get plain | grep -qiE '$CLIP_WORDS'"
# shellcheck disable=SC2016 # expands in the VM
on 'wpctl set-default "$(pw-dump | jq -er ".[] | select(.info.props[\"node.name\"] == \"myna-e2e-mic\") | .id")"' >/dev/null 2>&1
evidence microphone

suite_status
