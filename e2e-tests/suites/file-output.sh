#!/usr/bin/env bash
# snapshot: rig
# shard: 2
# requires: E2E_MYNA_DEB
# A captions File output is granted by picking it, anywhere in the home
# folder, on the installed snap and deb in a real desktop session:
#
#   1. Add Output, Save to a File..., the chooser, ~/Desktop/caps.txt: the
#      setup lists it with no dictations plug connected and no "Not saved"
#      on the Captions tab or from the daemon
#   2. the clip's words land in that file
#   3. the daemon restarts and still writes to it
#   3b. the file portal restarts under the running daemon, as it does at a
#      logout that leaves the user's services up, and it still writes
#   4. a second setup adds to that existing file through the open chooser,
#      which never asks to replace it and leaves what is in it
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM, whose steps run in myna-shot
INLIB='. $HOME/myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
PSHOT='$HOME/myna-shot/portal-shot.sh'
SUITE_NAME=file-output
export SUITE_NAME
S=shots/file-output
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
FILE='$HOME/Desktop/caps.txt'
PARAKEET='myna-parakeet:provider'
DICTATIONS="snap connections myna | grep -q 'personal-files.*myna:dictations.*:personal-files'"

dict() { on "$LIB; $1"; }
step() { echo "-- $1. $2"; }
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

step 0 "the rig: the deb, a fresh GNOME login where there is a shell, a corked Firefox playing the clip"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
PROXY=$(apt_proxy)
assert_on "the myna-config deb installs with its dependencies" \
    "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb && dpkg -s myna-config | grep -q '^Status: install ok installed'"
on 'mkdir -p myna-shot/out Desktop'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "precondition: Parakeet is connected" "snap connections myna | grep -q 'myna:backend.*$PARAKEET'"
assert_on "precondition: the dictations plug is not connected" "! $DICTATIONS"
assert_on "precondition: the file is not there" "! test -e $FILE"
# The deb's shell extension is only scanned at a GNOME login.
[ "$DESKTOP" != gnome ] || gnome_relogin
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_soon "the daemon is up" "$LIB && dictation_state_is idle"
assert_dict() {
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
assert_dict "the virtual keyboard is up" 'keys_start'
# GNOME starts in the Overview, where the chooser is not focused and the
# typed path goes to its search.
dict 'key escape'
assert_on "a null sink and an app named Firefox playing the clip into it" \
    "pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null &&
     systemd-run --user --unit=corker python3 myna-shot/cork-player.py Firefox myna_test_sink myna-shot/speech.wav"

step 1 "picking ~/Desktop/caps.txt in the chooser is the whole grant"
shot --monitor "file-output-pick-$REL" \
    waitfor:Diagnostics "tab:Captions" "waitfor:Setups" \
    "click:Add Setup" "popclick:Caption a video or call@$BTN" "waitfor:Delete Setup" \
    "click:Add Output@toggle button" "popclick:Save to a New File…@$BTN" wait:4 \
    "sh:mkdir -p out/shots/$SUITE_NAME && $PSHOT out/shots/$SUITE_NAME/01-chooser.png" \
    "sh:bash -c '$INLIB; chooser_save /home/ubuntu/Desktop caps.txt'" wait:1 \
    "sh:$PSHOT out/shots/$SUITE_NAME/02-typed.png; bash -c '$INLIB; key enter'" \
    "waitfor:~/Desktop/caps.txt" shot:$S/03-editor.png \
    "click:Back" "click:Use Caption a video or call" wait:3 shot:$S/04-captions-tab.png \
    || { echo "picking the file failed" >&2; FAILED=1; }
assert_on "the file exists" "test -f $FILE"
assert_on "the setup stores the picked path and a portal path" \
    "grep -q 'caps.txt' $STORE && grep -q '/doc/' $STORE"
assert_on "the dictations plug was never connected" "! $DICTATIONS"
assert_on "the setup is switched on" "grep -q \"^enabled-caption-graphs=\\['[^']\" $STORE"

step 2 "the clip's words land in the file, and nothing says Not saved"
assert_soon "the daemon is not complaining of a save" "! $(caption_is save 'Not saved')"
assert_on "the file holds the clip's words" \
    "end=\$((\$(date +%s) + 180)); until grep -qiE '$CLIP_WORDS' $FILE 2>/dev/null; do [ \$(date +%s) -lt \$end ] || exit 1; sleep 1; done"
evidence picked

step 3 "after the daemon restarts it still writes"
assert_on "the file's length now" "wc -c < $FILE > myna-shot/out/len-before"
assert_on "the daemon restarts" "systemctl --user restart snap.myna.myna.service"
assert_soon "the daemon is back and idle" "$LIB && dictation_state_is idle"
on 'systemctl --user kill -s USR1 corker; sleep 1; systemctl --user kill -s USR2 corker; true' >/dev/null 2>&1
assert_soon "more is written after the restart" \
    "[ \$(wc -c < $FILE) -gt \$(cat myna-shot/out/len-before) ]"
assert_soon "still no save complaint" "! $(caption_is save 'Not saved')"
shot --monitor "file-output-after-$REL" waitfor:Diagnostics "tab:Captions" wait:2 shot:$S/05-after-restart.png \
    || FAILED=1
evidence restarted

step 3b "after the file portal restarts it still writes"
on 'systemctl --user show -p MainPID --value snap.myna.myna.service > myna-shot/out/pid-before' >/dev/null 2>&1
assert_on "the file portal restarts" "systemctl --user restart xdg-document-portal.service"
assert_on "the file's length now" "wc -c < $FILE > myna-shot/out/len-before-portal"
# What a person needs: asking again soon saves, without a restart of theirs.
# The daemon replaces itself once the mount is seen dead (2 s on GNOME, about
# a minute on Plasma and Xfce, CI run 50876642846); a recording in between is
# told it is reconnecting, so the person asks again, as this does every 5 s.
# shellcheck disable=SC2016 # expands in the VM
assert_on "more is written after the portal restart, asking again until it is" \
    'for _ in $(seq 18); do
         systemctl --user kill -s USR1 corker; sleep 1; systemctl --user kill -s USR2 corker
         sleep 4
         [ $(wc -c < '"$FILE"') -gt $(cat myna-shot/out/len-before-portal) ] && exit 0
     done; exit 1'
assert_on "the daemon is idle" "$LIB && dictation_state_is idle"
on 'systemctl --user show -p MainPID --value snap.myna.myna.service > myna-shot/out/pid-after' >/dev/null 2>&1
echo "note: the daemon was replaced: $(on 'cmp -s myna-shot/out/pid-before myna-shot/out/pid-after && echo no || echo yes')"
assert_soon "and no save complaint is left" "! $(caption_is save 'Not saved')"
evidence portal-restarted

step 4 "an existing file is added to through the open chooser, and kept"
# GNOME's and Plasma's open chooser may only select on the first Enter. Xfce's
# is on the display the app is on, where a second one would press a button of
# the page it returns to.
CONFIRM='; sleep 1; key enter'
[ "$DESKTOP" != xubuntu ] || CONFIRM=''
assert_on "the file's length now" "wc -c < $FILE > myna-shot/out/len-before-open"
shot --monitor "file-output-existing-$REL" \
    waitfor:Diagnostics "tab:Captions" "waitfor:Setups" \
    "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" \
    "click:Add Output@toggle button" "popclick:Add to an Existing File…@$BTN" wait:4 \
    "sh:$PSHOT out/shots/$SUITE_NAME/06-open-chooser.png" \
    "sh:bash -c '$INLIB; key ctrl+l; keys_type /home/ubuntu/Desktop/caps.txt'" wait:1 \
    "sh:$PSHOT out/shots/$SUITE_NAME/07-open-typed.png; bash -c '$INLIB; key enter$CONFIRM'" \
    "waitfor:~/Desktop/caps.txt" shot:$S/08-second-setup.png \
    || { echo "adding to the existing file failed" >&2; FAILED=1; }
assert_on "two setups name the file, each with a portal path" \
    "[ \$(grep -o '/doc/[0-9a-f]*/caps.txt' $STORE | wc -l) -ge 2 ]"
assert_on "nothing in the file was lost" \
    "[ \$(wc -c < $FILE) -ge \$(cat myna-shot/out/len-before-open) ]"
on 'systemctl --user stop corker; true' >/dev/null 2>&1
suite_status
