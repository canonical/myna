#!/usr/bin/env bash
# snapshot: rig
# shard: 10
# requires: E2E_MYNA_DEB
# What a person does on the Transcribe tab, on the real model (the tree's
# Parakeet), the installed myna snap and the desktop's own session:
#
#   1. Open With (`myna-config FILE`): the dialog shows its progress, the
#      result says where the text went, the .txt is in Documents/Myna named
#      after the recording and holds the words; the same recording again is
#      saved beside it, numbered, and the first is untouched
#   2. the tab's own Choose File row and the desktop's chooser reach the
#      same result (GNOME)
#   3. a file that is no media, and one that cannot be read, fail at once
#      with their words, and leave no .txt behind
#   4. a setup whose model is not connected says so at once, with no .txt
#   5. text that cannot be saved is told before the transcription starts,
#      on a recording far longer than the 30 s the message may take: the
#      document portal's file system gone, the portal itself gone, and a
#      file output the daemon was never given; each ends with a working
#      control, so the failure is the cause
#   6. Stop ends a running job, keeps only what was heard, and the daemon
#      goes idle
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM, whose steps run in myna-shot
INLIB='. $HOME/myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
DOCS='$HOME/Documents/Myna'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
S=shots/transcribe
SUITE_NAME=transcribe
export SUITE_NAME
PARAKEET='myna-parakeet:provider'
DICTATIONS="snap connections myna | grep -q 'personal-files.*myna:dictations.*:personal-files'"
PID='systemctl --user show -p MainPID --value snap.myna.myna.service'
# shellcheck disable=SC2016 # expands in the VM
REPLACED='[ "$('"$PID"')" != "$(cat myna-shot/out/pid-before)" ]'
FILE_RESULT='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation FileResult'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
# shellcheck disable=SC2016 # expands in the VM
slowpoll() { printf 'sh:end=$(($(date +%%s) + 300)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
evidence() {
    dict "cd myna-shot/out
        snap connections myna > connections-$1.txt 2>&1
        grep -E '^(graphs|active-dictation-graph|speech-model)=' $STORE > keyfile-$1.txt 2>&1
        ls -l $DOCS > docs-$1.txt 2>&1
        $FILE_RESULT > fileresult-$1.txt 2>&1
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        sudo journalctl -u snap.myna-parakeet.server.service --no-pager -o short-precise > backend.log 2>&1
        true" >/dev/null 2>&1
    return 0
}
# open_with FILE: Settings asked to transcribe FILE, as the file manager does.
open_with() { echo "sh:./myna-config /home/ubuntu/Music/$1"; }
words() { echo "grep -qiE '$CLIP_WORDS' $1"; }
# Q NAME: the path of NAME in Documents/Myna, quoted for the VM's shell.
Q() { printf '"%s/%s"' "$DOCS" "$1"; }
# says SHOT REGEX FILE DESCRIPTION: the dialog for FILE shows text matching
# REGEX within seconds of opening, while the job would still be running.
says() {
    local out
    out=$(shot waitfor:Diagnostics "tab:Transcribe" "$(open_with "$3")" \
        "waitfor:$3" wait:"${5:-8}" shot:"$S/$1.png" dump 2>&1)
    if grep -qE "$2" <<<"$out"; then echo "PASS: $4"; else echo "FAIL: $4"; FAILED=1; echo "$out" | grep -E 'label|text' | head -20; fi
}
daemon_idle() { assert_soon "the daemon is idle" "$LIB && dictation_state_is idle"; }
# typed_path_broken VERSION: Nautilus (Debian's version) opens a typed file
# path's folder and selects nothing: 51.0 and 51.1, fixed in 51.2
# (task nautilus-51-2-unskip-transcribe-chooser).
typed_path_broken() {
    local v=${1#*:}
    v=${v%%-*}
    case $v in 51.[01] | 51.[01].* | 51.[01]~*) return 0 ;; esac
    return 1
}

step 0 "the rig: the deb, the recordings"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
PROXY=$(apt_proxy)
assert_on "the myna-config deb installs with its dependencies" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb && dpkg -s myna-config | grep -q '^Status: install ok installed' && which gst-launch-1.0 gst-discoverer-1.0"
on 'mkdir -p myna-shot/out Documents Music Desktop'
for name in meeting talk; do
    lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
        "$VM/home/ubuntu/Music/$name.wav"
done
# A recording far longer than any message may take: the clip 40 times over
# (some 19 minutes), whose transcription cannot end before a failure shows.
on 'python3 - <<PY
import wave
src = wave.open("Music/meeting.wav")
params, frames = src.getparams(), src.readframes(src.getnframes())
out = wave.open("Music/long.wav", "wb")
out.setparams(params)
for _ in range(40):
    out.writeframes(frames)
out.close()
PY
head -c 20000 /dev/urandom > Music/broken.wav
echo "not a recording" > Music/notes.txt'
assert_on "precondition: Parakeet is connected" "snap connections myna | grep -q 'myna:backend.*$PARAKEET'"
assert_on "precondition: the dictations plug is not connected" "! $DICTATIONS"
assert_on "precondition: Documents/Myna holds nothing" "! ls $DOCS/*.txt"
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_dict "the virtual keyboard is up" 'keys_start'
# GNOME starts in the Overview, where the chooser is not focused and the
# typed path goes to its search.
dict 'key escape'
assert_soon "the daemon is idle" "$LIB && dictation_state_is idle"

step 1 "Open With: progress, the result, the file, and a second run beside the first"
shot waitfor:Diagnostics "tab:Transcribe" "waitfor:Choose File" shot:$S/01-tab.png \
    || { echo "the Transcribe tab did not open" >&2; FAILED=1; }
shot waitfor:Diagnostics "tab:Transcribe" "$(open_with meeting.wav)" \
    "waitfor:Transcribing" shot:$S/02-running.png \
    "waitfor:Stop@$BTN" \
    "$(slowpoll "test -s $DOCS/meeting.txt")" \
    "waitfor:Saved to ~/Documents/Myna/meeting.txt" "waitfor:Show in Files" "waitfor:Open@$BTN" shot:$S/03-saved.png \
    "gone:Stop@$BTN" \
    || { echo "the first transcription did not finish" >&2; FAILED=1; }
assert_on "the text is saved after the recording, with its words" "$(words "$DOCS/meeting.txt")"
assert_on "Documents/Myna holds only that file" "[ \$(ls $DOCS | wc -l) = 1 ]"
assert_on "the dictations plug was never connected" "! $DICTATIONS"
assert_on "the text was written once, not twice (no doubled sentence)" \
    "[ \$(grep -ci 'sister carrie' $DOCS/meeting.txt) -le 1 ]"
on "cksum $DOCS/meeting.txt > myna-shot/out/first.cksum; cp $DOCS/meeting.txt myna-shot/out/meeting-first.txt" >/dev/null 2>&1
daemon_idle
evidence first
shot waitfor:Diagnostics "tab:Transcribe" "$(open_with meeting.wav)" \
    "$(slowpoll "test -s $(Q 'meeting 2.txt')")" \
    "waitfor:Saved to ~/Documents/Myna/meeting 2.txt" shot:$S/04-second.png \
    || { echo "the second transcription did not finish" >&2; FAILED=1; }
assert_on "the second run is numbered, with the words" "$(words "$(Q 'meeting 2.txt')")"
assert_on "the first text is untouched" "[ \"\$(cksum < $DOCS/meeting.txt)\" = \"\$(cut -d' ' -f1,2 myna-shot/out/first.cksum)\" ]"
daemon_idle
evidence second

step 2 "Choose File: the tab's own row and the desktop's chooser"
NAUTILUS=$(on "dpkg-query -W -f='\${Version}' nautilus" 2>/dev/null)
if [ "$DESKTOP" = gnome ] && typed_path_broken "$NAUTILUS"; then
    echo "SKIP: the chooser's typed path: Nautilus $NAUTILUS selects nothing (https://gitlab.gnome.org/GNOME/nautilus/-/work_items/4381)"
elif [ "$DESKTOP" = gnome ]; then
    shot waitfor:Diagnostics "tab:Transcribe" "click:Choose File" "sh:bash -c '$INLIB; wait_until 30 chooser_up'" \
        "sh:mkdir -p out/shots/$SUITE_NAME && \$HOME/myna-shot/portal-shot.sh out/shots/$SUITE_NAME/05-chooser.png" \
        "sh:bash -c '$INLIB; chooser_open_type /home/ubuntu/Music/talk.wav'" wait:1 \
        "sh:bash -c '$INLIB; chooser_open_confirm'" \
        "$(slowpoll "test -s $DOCS/talk.txt")" \
        "waitfor:Saved to ~/Documents/Myna/talk.txt" shot:$S/06-chosen.png \
        || { echo "Choose File did not transcribe the chosen file" >&2; FAILED=1; }
    assert_on "the chosen file's text is saved, with its words" "$(words "$DOCS/talk.txt")"
    daemon_idle
else
    echo "SKIP: the chooser's keys are driven on GNOME only"
fi

step 3 "a file that is not media, and one that cannot be read, fail at once"
shot waitfor:Diagnostics "tab:Transcribe" "$(open_with notes.txt)" \
    "waitfor:Myna can only transcribe audio and video files" shot:$S/07-not-media.png \
    || { echo "a text file was not refused in words" >&2; FAILED=1; }
shot waitfor:Diagnostics "tab:Transcribe" "$(open_with broken.wav)" \
    "waitfor:Myna cannot read this file" "waitfor:Close@$BTN" shot:$S/08-unreadable.png \
    || { echo "an unreadable recording did not say so" >&2; FAILED=1; }
assert_on "neither left a text behind" "! test -e $DOCS/notes.txt && ! test -e $DOCS/broken.txt"
daemon_idle

step 4 "a setup whose model is not connected says so at once"
assert_on "a Files setup naming Whisper (installed, not connected) is stored" \
    "snap list myna-whisper && ! snap connections myna | grep -q 'myna:backend.*myna-whisper' &&
     $EDIT add '{\"id\":\"whisper-files\",\"name\":\"Whisper files\",\"kind\":\"file\",\"model\":{\"provider\":\"myna-whisper\"},\"outputs\":[{\"sink\":{\"kind\":\"clipboard\"}}]}'"
shot waitfor:Diagnostics "tab:Transcribe" "$(open_with long.wav)" \
    "waitfor:which is not connected" shot:$S/09-not-connected.png \
    || { echo "the unconnected model was not told within 30 s" >&2; FAILED=1; }
assert_on "no text was left for it" "! test -e $DOCS/long.txt"
assert_on "the setup is taken away again" "sed -i '/^graphs=/d' $STORE"
daemon_idle
evidence notconnected

step 5a "text that cannot be saved: the document portal's file system is gone"
assert_on "the portal's file system is unmounted, the portal still answering" \
    'fusermount3 -uz /run/user/$(id -u)/doc || fusermount -uz /run/user/$(id -u)/doc; ! test -e /run/user/$(id -u)/doc/by-app'
says 10-portal-mount-gone "file sharing is not working" long.wav "the missing file sharing is told within 8 s of a 19 minute recording"
assert_on "no text was left, and no transcription ran" "! test -e $DOCS/long.txt"
daemon_idle
# The daemon's mount of the portal's file system is of the old one: it
# replaces itself once idle, and nothing here restarts it. A recording given
# in the seconds before it has, says it is reconnecting.
assert_on "the daemon's process now" "$PID > myna-shot/out/pid-before"
assert_on "the portal comes back, its file system with it" \
    'systemctl --user restart xdg-document-portal.service; for _ in $(seq 40); do test -d /run/user/$(id -u)/doc && break; sleep 0.5; done; test -d /run/user/$(id -u)/doc'
assert_soon "the daemon replaced itself, and is idle" "$LIB && $REPLACED && dictation_state_is idle"
says 11-portal-back "Saved to ~/Documents/Myna/meeting 3.txt" meeting.wav "with the portal back the recording saves (the control)" 45
daemon_idle
evidence portalmount

step 5b "text that cannot be saved: the document portal is gone"
# Taken before the portal goes: the daemon sees its mount die within 2 s and
# replaces itself while the portal is still down.
assert_on "the daemon's process before the portal is stopped" "$PID > myna-shot/out/pid-before"
assert_on "the portal is stopped and cannot start" \
    'systemctl --user mask --runtime xdg-document-portal.service && systemctl --user stop xdg-document-portal.service; fusermount3 -uz /run/user/$(id -u)/doc 2>/dev/null; true'
says 12-no-portal "The file could not be opened|would not share it|file sharing is not working" long.wav "the dialog says the file could not be shared"
assert_on "no text was left, and nothing transcribed" "! test -e $DOCS/long.txt"
assert_on "the portal is allowed to start again" \
    'systemctl --user unmask --runtime xdg-document-portal.service && systemctl --user restart xdg-document-portal.service; for _ in $(seq 40); do test -d /run/user/$(id -u)/doc && break; sleep 0.5; done; test -d /run/user/$(id -u)/doc'
assert_soon "the daemon replaced itself, and is idle" "$LIB && $REPLACED && dictation_state_is idle"

step 5c "text that cannot be saved: a file output the daemon was never given"
assert_on "a Files setup saving to a file nobody granted is stored" \
    "$EDIT add '{\"id\":\"ungranted\",\"name\":\"Ungranted\",\"kind\":\"file\",\"outputs\":[{\"sink\":{\"kind\":\"file\",\"path\":\"/home/ubuntu/Desktop/never.txt\"}}]}'"
says 13-ungranted "never.txt" long.wav "the ungranted file is told within 8 s of a 19 minute recording"
assert_on "nothing was written to it" "! test -s /home/ubuntu/Desktop/never.txt"
assert_on "the setup is taken away again" "sed -i '/^graphs=/d' $STORE"
daemon_idle
evidence ungranted

step 6 "Stop ends a running job and keeps only what was heard"
# Stop drops the audio the backend has not recognised yet (it took 17 to 32 s
# to drain): the result comes within seconds of the click, timed here with a
# 90 s ceiling for the wait. A job's start clears it.
# shellcheck disable=SC2016 # expands in the VM
STOP_RESULT="sh:date +%s.%N > out/stop-clicked.txt; s=\$(date +%s); until $FILE_RESULT | grep -q long; do [ \$((\$(date +%s) - s)) -lt 90 ] || exit 1; sleep 1; done; echo \$((\$(date +%s) - s)) > out/stop-seconds.txt"
shot waitfor:Diagnostics "tab:Transcribe" "$(open_with long.wav)" \
    "waitfor:long.wav" "waitfor:Stop@$BTN" wait:25 shot:$S/14-progress.png \
    "click:Stop@$BTN" shot:$S/15-stopping.png "$STOP_RESULT" \
    "waitfor:Saved to ~/Documents/Myna/long.txt" "waitfor:Close@$BTN" shot:$S/16-stopped.png \
    || { echo "Stop did not end the job within 90 s, or the dialog did not settle" >&2; FAILED=1; }
# What Stop waits for is the decode of the region the backend already holds
# (up to 30 s of audio): 2 to 5 s on a 2 vCPU lab VM, 5 to 12 s on the CI
# runners of run 51069651958. The drain it replaced took 17 to 63 s, so the
# promise is that the queue was dropped, which the server logs, and that the
# wait is a decode, not a drain. The click is stamped after the step ran, up to
# a second after the server's line (run 51091674127), so the journal is read
# from 30 s before it.
assert_on "the server dropped the audio queued behind Stop" \
    'sudo journalctl -u snap.myna-parakeet.server.service -u snap.myna-whisper.server.service --no-pager --since "@$(( $(cut -d. -f1 myna-shot/out/stop-clicked.txt) - 30 ))" | grep -E "commit drops|after the queued audio was dropped" | sed "s/^/  | /"; sudo journalctl -u snap.myna-parakeet.server.service -u snap.myna-whisper.server.service --no-pager --since "@$(( $(cut -d. -f1 myna-shot/out/stop-clicked.txt) - 30 ))" | grep -q "commit drops"'
assert_on "Stop's result arrived within 15 s, after $(on 'cat myna-shot/out/stop-seconds.txt' 2>/dev/null || echo no) s" \
    'test -s myna-shot/out/stop-seconds.txt && [ "$(cat myna-shot/out/stop-seconds.txt)" -le 15 ]'
assert_on "the daemon says the job is over" "$FILE_RESULT | grep -q long"
daemon_idle
# The clip is in it forty times. How much a runner gets through before Stop is
# its speed: 21 of them, 2026-12-18. All of it would be Stop ignored.
# shellcheck disable=SC2016 # expands in the VM
assert_on "only a part of the 19 minutes was kept (a fortieth of the words is the clip)" \
    'one=$(wc -w < myna-shot/out/meeting-first.txt); got=$(wc -w < $HOME/Documents/Myna/long.txt 2>/dev/null || echo 0); [ "$got" -lt $((one * 38)) ]'
assert_on "no empty text is left behind" "! find $DOCS -name '*.txt' -empty | grep -q ."
evidence stopped
suite_status
