#!/usr/bin/env bash
# snapshot: rig
# shard: 24
# requires: E2E_MYNA_DEB
# Dictation, a file setup and a captions setup at once, on the real models
# (Parakeet and Whisper, from the store), the installed myna snap and the
# desktop's own session. Nothing here is the fake backend: the new features
# run together, the way a person's machine runs them.
#
#   1. side by side: Add Setup > Start from scratch opens the setup page (Input,
#      Speech model, Steps, Outputs, in that order); its Model control picks
#      Whisper while Parakeet stays connected; one connect change, no
#      disconnect, the setup keeps the pick and Myna's own model is untouched
#   2. dictation still types, on Parakeet, with both models connected
#   2b. Diagnostics reads both models as connected (and, after step 3's
#      disconnect, the other as not connected); step 1 also opens the file
#      setup's Model Settings, which must show Whisper, not Myna's model
#   2c. When to transcribe shows what As spoken's own model does, not Myna's,
#      and says so under "As you speak" when that model cannot
#   3. Transcribe: a setup whose model is not connected ends at once with
#      that message; connected again, a recording ends on "Saved to
#      ~/Documents/Myna/<name>.txt", made and granted by Settings, with its
#      words in the file and the daemon never recording (no press, no pill);
#      Stop ends a running job with the dialog still open
#   4. Captions: an app source ("Firefox", a pulsesink-style client playing
#      the clip into a null sink) shows its words; paused, it reads "Waiting
#      for Firefox to play." without flipping; a File output gets a line per
#      sentence and holds the committed text the daemon published; the Add
#      Setup menu restores the ready-made setup; off GNOME the caption window
#      shows itself while the words play, and owns its bus name
#   5. everything on at once: dictation types while the captions run, and
#      the whole run ends with no AppArmor denial (run-suite.sh's gate)
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
S=shots/setups
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
DOCS='$HOME/Documents/Myna'
# shellcheck disable=SC2016 # expands in the VM, whose steps run in myna-shot
INLIB='. $HOME/myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
PSHOT='$HOME/myna-shot/portal-shot.sh'
# shellcheck disable=SC2016 # expands in the VM
CAPFILE='$HOME/Desktop/captions.txt'
PARAKEET='myna-parakeet:provider'
DICTATIONS="snap connections myna | grep -q 'personal-files.*myna:dictations.*:personal-files'"
WHISPER='myna-whisper:provider'
REPORT='Diagnostic report@text'
SETUP_PARTS='1. Input|2. Speech model|3. Steps (optional)|4. Outputs|Delete Setup'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
connected() { echo "snap connections myna | grep -q 'myna:backend.*$1'"; }
# slowpoll: up to 5 minutes by the clock, for a model that takes a while.
# shellcheck disable=SC2016 # expands in the VM
slowpoll() { printf 'sh:end=$(($(date +%%s) + 300)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
# captions_json: what the daemon says the captions hear, as JSON. busctl's
# JSON carries the string as it is: gdbus prints one holding an apostrophe in
# double quotes, which no sed of single quotes can undo.
captions_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data"; }
# caption_is FIELD REGEX: the first captions graph's field matches.
caption_is() { echo "$(captions_json) | jq -r '.captions[0].$1' | grep -qiE '$2'"; }
evidence() {
    dict "cd myna-shot/out
        cp field.json field-$1.json 2>/dev/null
        snap connections myna > connections-$1.txt 2>&1
        snap changes > changes-$1.txt 2>&1
        grep -E '^(graphs|active-dictation-graph|speech-model|enabled-caption-graphs)=' $STORE > keyfile-$1.txt 2>&1
        $(captions_json) > captions-$1.json 2>&1
        ls -l $DOCS > docs-$1.txt 2>&1
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# A dictation of the looped clip into the plain field.
dictate() {
    assert_dict "the field is cleared" 'field_clear'
    assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
    assert_dict "idle before the start" 'wait_until 30 dictation_state_is idle'
    assert_dict "recording" 'dictation_start 20'
    assert_dict "the daemon hears the clip" 'wait_until 20 dictation_hears_audio'
    # The clip says the phrase in its first seconds; the model needs them.
    sleep 12
    assert_dict "still recording at the stop" 'dictation_stop'
    assert_dict "idle after the stop" 'dictation_idle 60'
    assert_dict "the words are in the field" "words() { field_get plain | grep -qiE '$CLIP_WORDS'; }; wait_until 20 words"
}

step 0 "the rig: the deb, a virtual microphone, the field app, the recordings"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
assert_apt "the myna-config deb installs with its dependencies" /root/myna-config.deb -- "dpkg -s myna-config | grep -q '^Status: install ok installed' && which gst-launch-1.0 gst-discoverer-1.0"
on 'mkdir -p myna-shot/out Documents Music'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/Music/recording.wav"
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/Music/again.wav"
# A recording long enough to stop: the clip 12 times over.
on 'python3 - <<PY
import wave
src = wave.open("Music/recording.wav")
params, frames = src.getparams(), src.readframes(src.getnframes())
out = wave.open("Music/long.wav", "wb")
out.setparams(params)
for _ in range(12):
    out.writeframes(frames)
out.close()
PY'
assert_on "precondition: Parakeet is connected, Whisper installed and not" \
    "$(connected "$PARAKEET") && snap list myna-whisper && ! $(connected "$WHISPER")"
assert_on "precondition: no file or captions setup yet" \
    "! grep -q '\"kind\":\"file\"' $STORE && ! grep -q '\"kind\":\"captions\"' $STORE"
# Files are written through the document portal, so no plug is ever connected.
assert_on "precondition: the dictations plug is not connected" "! $DICTATIONS"
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'

step 1 "a file setup picks Whisper beside Parakeet"
shot --polkit allow --monitor "setups-sbs-$REL" \
    waitfor:Diagnostics shot:$S/01-transcribe.png "tab:Transcribe" "waitfor:Setups" \
    "click:Add Setup" "waitfor:Start from scratch" shot:$S/01b-add-menu.png \
    "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" \
    "order:$SETUP_PARTS" "waitfor:The file you transcribe" shot:$S/02-file-setup.png \
    "click:speech model, choose another or open its settings@toggle button" settle:1 shot:$S/02b-model-menu.png "popclick:Whisper@$RADIO" settle:2 shot:$S/02c-after-click.png \
    "$(poll "$(connected "$WHISPER")")" "waitfor:Whisper@label" settle:3 shot:$S/03-whisper-picked.png \
    "click:speech model, choose another or open its settings@toggle button" "popclick:Model Settings" \
    "waitfor:Whisper Settings" "waitfor:Connected to Myna." "gone:Parakeet" shot:$S/03b-whisper-settings.png \
    || { echo "picking Whisper, or its Model Settings page, failed" >&2; FAILED=1; }
# Model Settings of a setup opens the model the setup uses, not Myna's.
assert_on "Whisper is connected" "$(connected "$WHISPER")"
assert_on "Parakeet is still connected" "$(connected "$PARAKEET")"
# shellcheck disable=SC2016 # expands in the VM
assert_on "one connect change, no disconnect, for the pick" \
    '[ "$(snap changes | grep -c "Connect myna:backend to myna-whisper")" = 1 ] && ! snap changes | grep -q Disconnect'
# The first pick ever also stores Myna's own model (pin_myna_model); it used
# to lose the pick (side-by-side-first-pick-loses-model, fixed): no re-pick.
assert_on "the file setup keeps Whisper as its own model after the first pick" \
    "grep -o '\"kind\":\"file\"[^]]*' $STORE | grep -q '\"spec\":\"speech\",\"params\":{[^}]*\"provider\":\"myna-whisper\"'"
assert_on "Myna's own model is still Parakeet" "grep -q \"^speech-model='myna-parakeet'\" $STORE"
assert_soon "the daemon is back and idle" "$LIB && dictation_state_is idle"
evidence sidebyside

step 2 "dictation still types, on Parakeet"
dictate
assert_dict "Parakeet and Whisper both stay connected" "$(connected "$PARAKEET") && $(connected "$WHISPER")"
evidence dictation

step 2b "Diagnostics reads both connected models as connected"
shot waitfor:Diagnostics "tab:Diagnostics" "waittext:$REPORT=- Connected, used for dictation" \
    "waittext:$REPORT=myna-whisper" "notext:$REPORT=Not connected" shot:$S/04a-diagnostics.png \
    || { echo "Diagnostics does not read both models as connected" >&2; FAILED=1; }

step 2c "When to transcribe is about the model dictation runs on, not Myna's"
assert_on "the store is kept" "cp $STORE myna-shot/store-before"
shot waitfor:Diagnostics "waitfor:As you speak" shot:$S/04c-parakeet-streams.png \
    "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
    "click:speech model, choose another or open its settings@toggle button" "popclick:Whisper@$RADIO" \
    "$(poll "grep -o '\"kind\":\"dictation\"[^]]*' $STORE | grep -q myna-whisper")" \
    || { echo "As spoken did not take Whisper" >&2; FAILED=1; }
shot waitfor:Diagnostics "waitfor:When you stop" "gone:As you speak" shot:$S/04d-whisper-stops.png \
    "click:When to transcribe@combo box" wait:1 key:Up key:Return \
    "waitfor:Your speech model writes only when you stop" shot:$S/04e-noted.png \
    || { echo "When to transcribe does not follow As spoken's own model" >&2; FAILED=1; }
assert_on "the choice is stored" "grep -q \"^streaming-mode='streaming'\" $STORE"
assert_on "As spoken is as it was" "cp myna-shot/store-before $STORE.new && mv $STORE.new $STORE"

step 3 "Transcribe: a model that is not connected ends at once"
old_pid=$(on "$LIB; daemon_pid" 2>/dev/null)
assert_on "Whisper is disconnected" "sudo snap disconnect myna:backend $WHISPER"
assert_on "the daemon restarted without it" "$LIB && daemon_replaced '$old_pid' && ! $(connected "$WHISPER")"
# The positive control of step 2b: a disconnected model does read so.
shot waitfor:Diagnostics "tab:Diagnostics" "waittext:$REPORT=myna-whisper" "waittext:$REPORT=- Not connected" shot:$S/04b-diagnostics-control.png \
    || { echo "Diagnostics does not say a disconnected model is not connected" >&2; FAILED=1; }
started=$(date +%s)
shot waitfor:Diagnostics "tab:Transcribe" \
    "sh:./myna-config /home/ubuntu/Music/recording.wav" \
    "waitfor:which is not connected" shot:$S/04-not-connected.png \
    || { echo "the unconnected message did not show" >&2; FAILED=1; }
echo "-- the message took $(($(date +%s) - started)) s from launch to read"
assert_on "no recording was started for it" "test ! -e $DOCS/recording.txt"
evidence notconnected

FILE_RESULT='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation FileResult'
step 3b "Transcribe: connected again, with no plug and no grant to click"
assert_on "Whisper is connected again" "sudo snap connect myna:backend $WHISPER && systemctl --user restart snap.myna.myna.service && $LIB && wait_until 30 dictation_state_is idle"
shot waitfor:Diagnostics "tab:Transcribe" \
    "sh:./myna-config /home/ubuntu/Music/recording.wav" \
    "$(slowpoll "test -s $DOCS/recording.txt")" \
    "waitfor:Saved to ~/Documents/Myna/recording.txt" shot:$S/05-saved-without-a-grant.png \
    || { echo "the first recording did not save" >&2; FAILED=1; }
assert_on "it was saved with its words" "grep -qiE '$CLIP_WORDS' $DOCS/recording.txt"
assert_on "the dictations plug was never connected" "! $DICTATIONS"
assert_soon "the daemon is idle after it" "$LIB && dictation_state_is idle"
evidence sameagain

step 3b3 "Transcribe: allowed, a recording is saved"
# The server's journal is the only observable of which model heard a file: the
# job's result (FileResult) names no engine, the saved text is plain, and a
# file job is not a dictation, so it has no Past dictations entry to read.
before=$(on "sudo journalctl -u snap.myna-whisper.server.service --no-pager | grep -c 'Processing audio with duration 00:28'" 2>/dev/null || echo 0)
shot waitfor:Diagnostics "tab:Transcribe" \
    "sh:./myna-config /home/ubuntu/Music/again.wav" \
    "waitfor:again.wav" \
    "sh:bash -c '. ./dictation-lib.sh; ! dictation_state_is recording'" shot:$S/05-running.png \
    "$(slowpoll "test -s $DOCS/again.txt")" \
    "waitfor:Saved to ~/Documents/Myna/again.txt" shot:$S/06-saved.png \
    || { echo "the file did not save" >&2; FAILED=1; }
assert_on "the text is in Documents/Myna" "grep -qiE '$CLIP_WORDS' $DOCS/again.txt"
assert_on "Whisper, not Parakeet, transcribed it" \
    "[ \$(sudo journalctl -u snap.myna-whisper.server.service --no-pager | grep -c 'Processing audio with duration 00:28') -gt ${before:-0} ]"
assert_soon "the daemon never recorded for it and is idle" "$LIB && dictation_state_is idle"
evidence transcribed

step 3c "Transcribe: Stop ends a running job with the dialog open, and keeps what was heard"
# The result must come within 90 s of the click, by the clock.
# shellcheck disable=SC2016 # expands in the VM
TIMED_RESULT="sh:s=\$(date +%s); until $FILE_RESULT | grep -q long; do [ \$((\$(date +%s) - s)) -lt 90 ] || exit 1; sleep 1; done; echo \$((\$(date +%s) - s)) > out/stop-seconds.txt"
shot waitfor:Diagnostics "tab:Transcribe" \
    "sh:./myna-config /home/ubuntu/Music/long.wav" settle:3 shot:$S/07a-launched.png \
    "waitfor:Stop@$BTN" "waitfor:long.wav" shot:$S/07-stop-offered.png \
    "click:Stop@$BTN" shot:$S/07b-stopping.png "$TIMED_RESULT" \
    "waitfor:Saved to ~/Documents/Myna/long.txt" shot:$S/08-stopped.png \
    || { echo "Stop did not end the job within 90 s, or the dialog did not settle" >&2; FAILED=1; }
assert_on "Stop's result arrived, after $(on 'cat myna-shot/out/stop-seconds.txt' 2>/dev/null || echo no) s" 'test -s myna-shot/out/stop-seconds.txt'
# Whatever Stop did, the file job has to be over before the captions need the
# model: it ends when the heard audio has been transcribed.
assert_on "the file job is over" \
    "end=\$((\$(date +%s) + 360)); until $FILE_RESULT | grep -q long; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 2; done"
assert_soon "the daemon is idle again" "$LIB && dictation_state_is idle"
assert_soon "what was heard before Stop is kept" "grep -qiE '$CLIP_WORDS' $DOCS/long.txt"
evidence stopped

step 4 "Captions: an app source plays into a null sink"
assert_dict "the field is empty before the captions start" 'field_clear'
assert_on "a null sink and an app playing the clip into it" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null &&
     systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/speech.wav"
assert_soon "the app's stream is on the graph" \
    "pw-dump | jq -e '.[] | select(.info.props[\"application.name\"] == \"Firefox\" and .info.props[\"media.class\"] == \"Stream/Output/Audio\")'"
shot --monitor "setups-captions-$REL" \
    waitfor:Diagnostics shot:$S/09-captions-tab.png "tab:Captions" "waitfor:Setups" \
    "click:Add Setup" "waitfor:Caption a video or call" "waitfor:Start from scratch" shot:$S/09b-add-menu.png \
    "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" \
    "order:$SETUP_PARTS" "waitfor:Listen to" "waitfor:Captions on screen" shot:$S/09c-scratch-captions.png \
    "gone:Default microphone" "click:Delete Setup" "waitfor:Add Setup" \
    "click:Add Setup" "popclick:Caption a video or call@$BTN" "waitfor:Delete Setup" \
    "order:$SETUP_PARTS" "waitfor:Firefox" shot:$S/09d-ready-made.png \
    "click:Add Output@toggle button" "popclick:Save to a New File…@$BTN" \
    "sh:bash -c '$INLIB; wait_until 30 chooser_up'" "sh:mkdir -p out/shots/setups && $PSHOT out/shots/setups/10a-chooser.png" \
    "sh:bash -c '$INLIB; chooser_save /home/ubuntu/Desktop captions.txt'" wait:1 \
    "sh:$PSHOT out/shots/setups/10b-typed.png; bash -c '$INLIB; key enter'" \
    "$(poll "grep -qF 'captions.txt' $STORE")" "waitfor:captions.txt" shot:$S/10-captions-setup.png \
    "click:Back" "click:Use Caption a video or call" \
    "$(poll "grep -q \"^enabled-caption-graphs=\\['[^']\" $STORE")" \
    "$(slowpoll "$(caption_is text "$CLIP_WORDS")")" \
    shot:$S/11-captions-on.png \
    || { echo "the captions setup failed" >&2; FAILED=1; }
evidence captions
assert_on "the setup is switched on" "grep -q \"^enabled-caption-graphs=\\['[^']\" $STORE"
assert_on "the daemon reports the captions graph listening to Firefox" \
    "$(caption_is status 'listening')"
# The text is the latest sentence and rolls on: wait for it to be the clip's.
assert_soon "its words are the clip's, not the file setup's" "$(caption_is text "$CLIP_WORDS")"
assert_on "no caption failed or complained about the microphone" \
    "! $(captions_json) | jq -r '.captions[].message' | grep -qiE 'microphone|trying again|failed'"

# A line is written when a heard piece ends a sentence: pause only after one.
assert_on "a first sentence reached the File output" \
    "end=\$((\$(date +%s) + 120)); until test -s $CAPFILE; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 1; done"

step 4b "Captions: paused, the app reads Waiting for Firefox to play, steady"
assert_on "Firefox pauses (its stream is corked, as a browser's is)" \
    'systemctl --user kill -s USR1 corker && sleep 2 && pw-dump | jq -e ".[] | select(.type == \"PipeWire:Interface:Node\" and .info.props[\"application.name\"] == \"Firefox\" and .info.state == \"idle\")"'
assert_soon "the caption reads: Waiting for Firefox to play." "$(caption_is message '^Waiting for Firefox to play\.$')"
# Twelve seconds of a paused app: the line must not flip to a failure and
# back (Trying again, Microphone silent, Listening).
# The twelve statuses come back, so a flip says what it flipped to.
seen=$(on "for _ in \$(seq 12); do $(captions_json) | jq -r '.captions[0].status + \"/\" + .captions[0].message' | tr ' ' _; sleep 1; done" 2>/dev/null | tr '\n' ' ')
if [ "$(tr ' ' '\n' <<< "$seen" | grep . | sort -u | wc -l)" = 1 ] && grep -q Waiting_for_Firefox_to_play <<< "$seen"; then
    echo "PASS: twelve seconds paused never flip the status"
else
    echo "FAIL: twelve seconds paused never flip the status"
    echo "note: the caption's status/message each second: $seen"
    FAILED=1
fi
# The source is quiet, so every line has been written (a pause ends the line):
# the file holds the committed words, and the same ones, as the daemon
# published them, whatever the line breaks.
assert_soon "the File output holds the committed text the daemon published, apart from line breaks" \
    "$(captions_json) | python3 myna-shot/captions-vs-file.py $CAPFILE"
on "$(captions_json) | python3 myna-shot/captions-vs-file.py $CAPFILE > myna-shot/out/captions-vs-file.txt 2>&1; cp $CAPFILE myna-shot/out/captions-paused.txt; true" >/dev/null 2>&1
assert_on "Firefox plays again" 'systemctl --user kill -s USR2 corker'
assert_soon "the caption listens again" "$(caption_is status 'listening')"
evidence paused
assert_dict "captions typed nothing into the focused field" "field_is plain ''"

step 4c "Captions: the File output has a line per sentence"
assert_on "captions.txt is on the Desktop with the clip's words" "grep -qiE '$CLIP_WORDS' $CAPFILE"
# A line is written when a heard piece ends a sentence or the session ends.
assert_on "the file has lines and none is empty" \
    "[ \$(wc -l < $CAPFILE) -ge 1 ] && ! grep -q '^\$' $CAPFILE"
assert_on "no line holds two sentences" \
    "! grep -qE '[.?!…] [A-Za-z]' $CAPFILE"
on "cp $CAPFILE myna-shot/out/captions.txt" >/dev/null 2>&1

if [ "$DESKTOP" = gnome ]; then
    step 4d "Captions: the tab has no overlay button, and opens no window"
    shot waitfor:Diagnostics "tab:Captions" "waitfor:Setups" shot:$S/12-show-captions.png \
        || { echo "the Captions tab did not open" >&2; FAILED=1; }
    # The deb installed mid-session: gnome-shell only scans extensions at its
    # next start, so the overlay itself is drawn after a re-login, which this
    # suite does not do (unproven here, see the report).
    assert_on "the deb ships the shell extension" \
        'test -f /usr/share/gnome/gnome-shell/extensions/myna-shell@canonical.com/metadata.json'
    assert_on "no caption window was opened" '! pgrep -x myna-captions'
else
step 4d "Captions: no button; the window shows itself while the words play"
# The deb went in mid-session: its autostart entry starts the host at the
# next login, which this suite does not do, so it starts it as login would.
on '. myna-shot/dictation-lib.sh; hud_host_start' >/dev/null 2>&1
assert_hud_host_up
shot waitfor:Diagnostics "tab:Captions" "waitfor:Setups" "gone:Show Captions" \
    "gone:Caption Window" "$(poll 'pgrep -x myna-captions')" wait:3 \
    "sh:pgrep -x myna-captions" shot:$S/12-show-captions.png "sh:sleep 4" \
    || { echo "the caption window did not come up by itself" >&2; FAILED=1; }
assert_on "the caption window's process is still up" 'pgrep -x myna-captions'
assert_caption_window
# shellcheck disable=SC2016 # expands in the VM
[ "$DESKTOP" != xubuntu ] || assert_on "the caption window is more than a 1x1 mapping" \
    'export DISPLAY=${DISPLAY:-:0}; for w in $(xdotool search --onlyvisible --pid "$(pgrep -x myna-captions)"); do eval "$(xdotool getwindowgeometry --shell $w)"; [ "$WIDTH" -gt 300 ] && [ "$HEIGHT" -gt 60 ] && exit 0; done; exit 1'
ATSPI=$(mktemp)
cat > "$ATSPI" <<'PY'
import sys
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi

words, found, buttons = sys.argv[1].lower(), False, []
desktop = Atspi.get_desktop(0)
print("apps:", [desktop.get_child_at_index(i).get_name() for i in range(desktop.get_child_count())])
def walk(node, depth=0):
    global found
    name = node.get_name() or ""
    role = node.get_role_name()
    print("  " * depth + role, repr(name), repr(node.get_description() or ""))
    if any(w in name.lower() for w in words.split("|")):
        found = True
    if "button" in role:
        buttons.append(name)
    for i in range(node.get_child_count()):
        walk(node.get_child_at_index(i), depth + 1)
for i in range(desktop.get_child_count()):
    app = desktop.get_child_at_index(i)
    if "captions" in (app.get_name() or "").lower():
        walk(app)
print("text read:", found, "buttons:", buttons)
sys.exit(0 if found and buttons else 1)
PY
lxc file push "$ATSPI" "$VM/home/ubuntu/myna-shot/atspi-walk.py" --uid 1000 --gid 1000 >/dev/null; rm -f "$ATSPI"
assert_on "an AT-SPI client reads the caption window's words and its button" \
    ". myna-shot/dictation-lib.sh; session_env; python3 myna-shot/atspi-walk.py '$CLIP_WORDS' > myna-shot/out/atspi-captions.txt 2>&1; r=\$?; cat myna-shot/out/atspi-captions.txt; exit \$r"
on 'pkill -x myna-captions; true' >/dev/null 2>&1
fi
evidence window

step 5 "everything at once: dictation types while the captions run"
assert_on "the captions are still on and the file setup is still Whisper" \
    "grep -q \"^enabled-caption-graphs=\\['[^']\" $STORE && $(connected "$WHISPER") && $(connected "$PARAKEET")"
dictate
assert_on "the captions kept listening through it" "$(caption_is status 'listening|waiting')"
evidence final
on 'systemctl --user stop corker; true' >/dev/null 2>&1
suite_status
