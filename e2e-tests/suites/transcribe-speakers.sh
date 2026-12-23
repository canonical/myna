#!/usr/bin/env bash
# snapshot: rig
# shard: 23
# requires: E2E_MYNA_DEB E2E_DIARIZATION_SNAP|E2E_DIARIZATION_CHANNEL
# diarization: sideload
# Speaker labels, on the real models: the tree's Parakeet for the words and
# the diarization snap (sideloaded, E2E_DIARIZATION_SNAP and _COMP, or the
# store's, E2E_DIARIZATION_CHANNEL) for who
# said them, on a two-voice clip made with two espeak-ng voices.
#
#   1. a Files setup of the person's own, made on the Transcribe tab: typing
#      its Name keeps the focus and the caret in the field (no refresh steals
#      them while the keyfile reloads), Label speakers switches on and is
#      stored
#   2. the clip given to Settings gives "Speaker 1:" and "Speaker 2:"
#      paragraphs in the saved text, and the dialog offers a name for each
#   3. renaming Speaker 1 in the dialog rewrites the saved text at once,
#      keeps the focus and the caret in that field, and leaves Speaker 2
#   4. live captions of the same clip with Label speakers on carry two
#      speakers in the daemon's Captions property, and in the file they are
#      saved to, every line names its speaker
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
DOCS='$HOME/Documents/Myna'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
S=shots/transcribe-speakers
PARAKEET='myna-parakeet:provider'
DIARIZATION='myna-diarization:provider'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
# shellcheck disable=SC2016 # expands in the VM
slowpoll() { printf 'sh:end=$(($(date +%%s) + 300)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
captions_json() { printf '%s\n' "busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Captions | jq -r .data"; }
evidence() {
    dict "cd myna-shot/out
        snap connections myna > connections-$1.txt 2>&1
        grep -E '^(graphs|enabled-caption-graphs|speech-model)=' $STORE > keyfile-$1.txt 2>&1
        cp \$(eval echo $DOCS)/*.txt . 2>/dev/null
        $(captions_json) > captions-$1.json 2>&1
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        sudo journalctl -u snap.myna-diarization.server.service --no-pager -o short-precise > diarization.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# Q NAME: the path of NAME in Documents/Myna, quoted for the VM's shell.
Q() { printf '"%s/%s"' "$DOCS" "$1"; }
daemon_idle() { assert_soon "the daemon is idle" "$LIB && dictation_state_is idle"; }

step 0 "the rig: the deb, the diarization snap connected, a two-voice clip"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
PROXY=$(apt_proxy)
assert_on "the myna-config deb installs with its dependencies" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb && dpkg -s myna-config | grep -q '^Status: install ok installed' && which gst-launch-1.0 gst-discoverer-1.0"
assert_on "espeak-ng is installed for the voices" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} espeak-ng"
on 'mkdir -p myna-shot/out Documents Music'
# Four turns, a man and a woman, each long enough to be a turn.
on 'python3 - <<PY
import subprocess, wave
turns = [
    ("en-us+m3", 40, 140, "The quarterly report is finished, and I would like to walk through the numbers with you today. Revenue grew in every region, and the costs we feared did not arrive."),
    ("en-us+f4", 80, 165, "That is good news. Before we celebrate, I want to understand the southern region, because last month it was the one that worried everybody on the team."),
    ("en-us+m3", 40, 140, "The southern region recovered after we changed the schedule of the deliveries. The customers stopped complaining, and the repeat orders came back within two weeks."),
    ("en-us+f4", 80, 165, "Then we should keep that schedule, and write it down for the other regions, so that nobody has to learn the same lesson a second time."),
]
out = None
for i, (voice, pitch, speed, text) in enumerate(turns):
    subprocess.run(["espeak-ng", "-v", voice, "-p", str(pitch), "-s", str(speed), "-w", f"/tmp/turn{i}.wav", text], check=True)
    w = wave.open(f"/tmp/turn{i}.wav")
    if out is None:
        out = wave.open("Music/dialogue.wav", "wb")
        out.setparams(w.getparams())
    out.writeframes(w.readframes(w.getnframes()))
    out.writeframes(b"\0" * int(w.getframerate() * 2 * 0.8))
out.close()
PY'
assert_on "the clip is longer than 30 s" \
    "python3 -c \"import wave; w = wave.open('Music/dialogue.wav'); import sys; sys.exit(0 if w.getnframes() / w.getframerate() > 30 else 1)\""
assert_on "the diarization snap is installed, its model with it" \
    "snap list myna-diarization && snap components myna-diarization | grep -q installed"
assert_on "the diarization snap is connected to Myna beside Parakeet" \
    "sudo snap connect myna:backend $DIARIZATION; snap connections myna | grep -q 'myna:backend.*$DIARIZATION' && snap connections myna | grep -q 'myna:backend.*$PARAKEET' && systemctl --user restart snap.myna.myna.service"
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_dict "the virtual keyboard is up" 'keys_start'
assert_soon "the daemon is idle" "$LIB && dictation_state_is idle"
assert_on "the diarization server is running" "systemctl is-active snap.myna-diarization.server.service"

step 1 "a Files setup of the person's own: typing its Name keeps focus and caret"
shot waitfor:Diagnostics "tab:Transcribe" "waitfor:Setups" \
    "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" dump \
    "click:Name@text" "key:ctrl+a" "type:Interview with Alice" settle:1 shot:$S/00-typed.png dump \
    "focused:Name@text" "caretend:Name@text" "waittext:Name@text=Interview with Alice" wait:2 \
    "focused:Name@text" "caretend:Name@text" "waittext:Name@text=Interview with Alice" shot:$S/01-named.png \
    "click:Label speakers" \
    "$(poll "grep -q speaker_labels $STORE")" shot:$S/02-labels-on.png \
    || { echo "making the setup, naming it or switching on Label speakers failed" >&2; FAILED=1; }
assert_on "the setup carries its name as typed, whole" "grep -q 'Interview with Alice' $STORE"
assert_on "Label speakers is stored on a setup" "grep -Eq 'speaker_labels.{0,2}:true' $STORE"
evidence setup

step 2 "the two-voice clip gives Speaker 1 and Speaker 2"
shot waitfor:Diagnostics "tab:Transcribe" "sh:./myna-config /home/ubuntu/Music/dialogue.wav" \
    "waitfor:Transcribing" shot:$S/03-running.png \
    "$(slowpoll "test -s $DOCS/dialogue.txt")" \
    "waitfor:Rename speakers to update the saved transcript" "waitfor:Saved to ~/Documents/Myna/dialogue.txt" dump shot:$S/04-speakers.png \
    || { echo "the speakers were not offered in the result" >&2; FAILED=1; }
assert_on "the text has Speaker 1 paragraphs" "grep -q '^Speaker 1: ' $DOCS/dialogue.txt"
assert_on "the text has Speaker 2 paragraphs" "grep -q '^Speaker 2: ' $DOCS/dialogue.txt"
assert_on "every paragraph is a labelled one, with words" \
    "! grep -v '^\$' $DOCS/dialogue.txt | grep -qvE '^Speaker [0-9]+: .*[a-z]'"
assert_on "the speakers take turns (at least three paragraphs)" "[ \$(grep -c '^Speaker' $DOCS/dialogue.txt) -ge 3 ]"
assert_on "the words are the clip's" "grep -qiE 'quarterly|southern|schedule' $DOCS/dialogue.txt"
on "cp $DOCS/dialogue.txt myna-shot/out/dialogue-labelled.txt" >/dev/null 2>&1
evidence labelled

step 3 "renaming a speaker in the dialog rewrites the saved text and keeps the caret"
shot waitfor:Diagnostics "tab:Transcribe" "sh:./myna-config /home/ubuntu/Music/dialogue.wav" \
    "$(slowpoll "test -s $(Q 'dialogue 2.txt')")" \
    "waitfor:Rename speakers to update the saved transcript" \
    "click:Speaker 1@text" "type:Alice" "focused:Speaker 1@text" "caretend:Speaker 1@text" \
    "waittext:Speaker 1@text=Alice" wait:2 \
    "focused:Speaker 1@text" "caretend:Speaker 1@text" shot:$S/05-renamed.png \
    || { echo "renaming Speaker 1 failed, or the caret left its field" >&2; FAILED=1; }
assert_on "the saved text calls the first speaker Alice" "grep -q '^Alice: ' $(Q 'dialogue 2.txt')"
assert_on "no paragraph is still Speaker 1" "! grep -q '^Speaker 1: ' $(Q 'dialogue 2.txt')"
assert_on "Speaker 2 is unchanged" "grep -q '^Speaker 2: ' $(Q 'dialogue 2.txt')"
assert_on "the first transcript, another file, keeps its labels" "grep -q '^Speaker 1: ' $DOCS/dialogue.txt"
daemon_idle
evidence renamed

step 4 "live captions with Label speakers show two speakers, and save them"
# Where the confined daemon writes without a portal grant.
CAPS=/home/ubuntu/snap/myna/common/caps.txt
assert_on "an empty file for the captions" ": > $CAPS"
assert_on "a null sink and an app named Firefox playing the clip into it, over and over" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null &&
     systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink Music/dialogue.wav"
assert_on "a captions setup with Label speakers is stored and switched on" \
    "$EDIT add '{\"id\":\"cap-speakers\",\"name\":\"Caption speakers\",\"kind\":\"captions\",\"source\":{\"kind\":\"app\",\"name\":\"Firefox\"},\"speaker_labels\":true,\"outputs\":[{\"sink\":{\"kind\":\"captions\"}},{\"sink\":{\"kind\":\"file\",\"path\":\"$CAPS\",\"grant\":\"$CAPS\"}}]}' set enabled-caption-graphs \"['cap-speakers']\""
assert_soon "the caption is listening" "$(captions_json) | jq -r '.captions[0].status' | grep -qiE 'listening'"
assert_on "two speakers are told in the turns of the captions within 3 minutes" \
    "end=\$((\$(date +%s) + 180)); until [ \"\$($(captions_json) | jq -r '[.captions[0].turns[]?.speaker] | unique | length')\" -ge 2 ] 2>/dev/null; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 2; done"
assert_on "two speakers are named in the file within 3 minutes" \
    "end=\$((\$(date +%s) + 180)); until grep -q '^Speaker 1: .*[a-z]' $CAPS && grep -q '^Speaker 2: .*[a-z]' $CAPS; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 2; done"
assert_on "every line in the file names its speaker" "! grep -qvE '^Speaker [0-9]+: ' $CAPS"
on "cp $CAPS myna-shot/out/captions-saved.txt; $(captions_json) > myna-shot/out/captions-speakers.json" >/dev/null 2>&1
evidence captions
on 'systemctl --user stop corker; true' >/dev/null 2>&1
suite_status
