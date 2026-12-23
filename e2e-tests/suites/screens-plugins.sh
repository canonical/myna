#!/usr/bin/env bash
# snapshot: dictation
# shard: 31
# The Plugins page and the Add Setup menus, driven the way a person drives
# them, on the snapshot's real snapd (Parakeet and Whisper installed, the
# fake backend connected, no text add-on).
#
#   1. Plugins lists every speech model family with what it downloads and its
#      languages, the installed ones marked Installed with a Remove button,
#      the rest an Install button; the text plugins list their steps
#   2. a family's language summary opens its list of languages
#   3. an add-on install refused at the polkit prompt puts the button back
#      and installs nothing; allowed it installs, the row turns to Remove,
#      and Remove takes it away again
#   3b. a voice installs from the Voices group with no voice snap on the
#      machine (one prompt), the snap is connected to Myna and the voice is
#      listed as installed; removing the snap takes it away
#   4. Add Setup on the Dictation, Captions and Transcribe pages lists the
#      ready-made setups and Start from scratch, each adds the setup to the
#      store, and Escape closes the menu without adding anything
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

S=shots/screens-plugins
# shellcheck disable=SC2016 # expands in the VM
KEYFILE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
step() { echo "-- $1. $2"; }
# slowpoll "command": wait up to 10 minutes for a command, as a shot step.
# shellcheck disable=SC2016 # runs in the VM
slowpoll() { printf 'sh:end=$(($(date +%%s) + 600)); while [ $(date +%%s) -lt $end ]; do { %s; } >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1' "$1"; }
# graphs_named NAME: how many stored setups carry the name.
graphs_named() { printf "grep -o '\"name\":\"%s\"' %s | wc -l" "$1" "$KEYFILE"; }

step 0 "the precondition: two models installed, no add-on"
assert_on "Parakeet and Whisper are installed, FunASR is not" \
    'snap list myna-parakeet && snap list myna-whisper && ! snap list myna-funasr'
assert_on "no text add-on is installed" '! snap list myna-translation && ! snap list myna-text'

step 1 "the Plugins page lists the families and their states"
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" \
    "waitfor:Speech Models" "waitfor:Text plugins" \
    "waitfor:Parakeet@list item" "waitfor:Whisper@list item" "waitfor:FunASR@list item" \
    "waitfor:IndicConformer@list item" "waitfor:Nemotron@list item" \
    "waitfor:Remove@$BTN" "waitfor:Installed" \
    "waitfor:Install FunASR" "waitfor:Install IndicConformer" "waitfor:Install Nemotron" \
    "waitfor:Install Writing Tools" "waitfor:Install Translation" \
    "enabled:Install Translation" "enabled:Install FunASR" \
    "waitfor:Steps: Translate" "waitfor:Steps: Tidy up speech" \
    shot:$S/01-plugins.png unnamed \
    || { echo "the Plugins page did not list the families" >&2; FAILED=1; }

step 2 "a family's languages open as a list"
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" \
    "click:Languages: English, Deutsch +23" "waitfor:Slovenčina" shot:$S/02-languages.png \
    key:Escape "gone:Slovenčina" "waitfor:Speech Models" \
    || { echo "the languages did not open" >&2; FAILED=1; }

step 3 "an add-on install: refused, then allowed, then removed"
shot --polkit deny \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" \
    "click:Install Translation" "sh:sleep 8" "waitfor:Install Translation" "enabled:Install Translation" \
    shot:$S/03-refused.png \
    || { echo "the refused install failed" >&2; FAILED=1; }
assert_on "a refused prompt installed nothing" '! snap list myna-translation'
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" \
    "click:Install Translation" \
    "$(slowpoll 'snap list myna-translation')" \
    "gone:Install Translation" "waitfor:Remove Translation" shot:$S/04-installed.png unnamed \
    || { echo "the add-on install failed" >&2; FAILED=1; }
assert_on "myna-translation is installed" 'snap list myna-translation'
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" \
    "waitfor:Remove Translation" "click:Remove Translation" \
    "$(slowpoll '! snap list myna-translation')" \
    "gone:Remove Translation" "waitfor:Install Translation" shot:$S/05-removed.png \
    || { echo "the add-on removal failed" >&2; FAILED=1; }
assert_on "myna-translation is gone again" '! snap list myna-translation'

step 3 "(b) a voice installs from the Voices group"
assert_on "no voice snap is installed" '! snap list myna-piper'
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" \
    "waitfor:Voices" "waitfor:Piper Voices" "waitfor:Install Norman (English)" \
    "scrollat:640,450#40" shot:$S/05b-voices.png "click:Install Norman (English)" \
    "$(slowpoll 'snap list myna-piper')" \
    "waitfor:Remove Norman (English)" "waitfor:Installed voice" "scrollat:640,450#40" shot:$S/05c-voice-installed.png unnamed \
    || { echo "the voice install failed" >&2; FAILED=1; }
assert_on "myna-piper is installed with the Norman voice component" \
    'snap list --all myna-piper | grep -q myna-piper && snap components myna-piper | grep -q "voice-en-us-norman.*installed"'
assert_on "Myna is connected to the voice snap" \
    'snap connections myna | grep -q "myna:backend.*myna-piper:provider"'
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Plugins@list item" \
    "waitfor:Remove Piper Voices" "click:Remove Piper Voices" \
    "$(slowpoll '! snap list myna-piper')" \
    "gone:Remove Piper Voices" "waitfor:Install Norman (English)" "scrollat:640,450#40" shot:$S/05d-voice-removed.png \
    || { echo "the voice removal failed" >&2; FAILED=1; }
assert_on "the voice snap is gone again" '! snap list myna-piper'

step 4 "Add Setup on the three pages"
BEFORE=$(on "$(graphs_named 'Clean and tidy')" 2>/dev/null || echo 0)
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Add Setup" \
    "waitfor:Start from scratch" "waitfor:Clean and tidy" "waitfor:Translate" "waitfor:Interpreter" \
    shot:$S/06-dictation-menu.png key:Escape "gone:Start from scratch" \
    || { echo "the dictation Add Setup menu failed" >&2; FAILED=1; }
assert_on "Escape added nothing" "[ \"\$($(graphs_named 'New setup'))\" = 0 ]"
shot --polkit allow \
    waitfor:Diagnostics "waitfor:Add Setup" "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" \
    "$(poll "[ \"\$($(graphs_named 'New setup'))\" -ge 1 ]")" shot:$S/07-scratch.png \
    || { echo "Start from scratch failed" >&2; FAILED=1; }
assert_on "Start from scratch stored a New setup" "[ \"\$($(graphs_named 'New setup'))\" -ge 1 ]"
echo "Clean and tidy before: $BEFORE"
shot --polkit allow \
    waitfor:Diagnostics "tab:Captions" "waitfor:Setups" "click:Add Setup" \
    "waitfor:Caption a video or call" "waitfor:Start from scratch" shot:$S/08-captions-menu.png \
    "popclick:Caption a video or call@$BTN" "waitfor:Delete Setup" \
    "$(poll "[ \"\$($(graphs_named 'Caption a video or call'))\" -ge 1 ]")" \
    || { echo "the captions preset failed" >&2; FAILED=1; }
assert_on "the ready-made captions setup is stored" "[ \"\$($(graphs_named 'Caption a video or call'))\" -ge 1 ]"
shot --polkit allow \
    waitfor:Diagnostics "tab:Transcribe" "waitfor:Setups" shot:$S/09-transcribe.png unnamed \
    "click:Add Setup" "waitfor:Start from scratch" key:Escape "gone:Start from scratch" \
    "waitfor:Setups" \
    || { echo "the Transcribe tab failed" >&2; FAILED=1; }
# shellcheck disable=SC2016 # expands in the VM
on 'cp $HOME/snap/myna/common/.config/glib-2.0/settings/keyfile myna-shot/out/keyfile-final.txt' >/dev/null 2>&1

step 5 "Settings printed no critical or warning"
assert_on "app.log has no GTK or GLib critical or warning" \
    '. myna-shot/dictation-lib.sh; app_log_clean myna-shot/out/app.log'
suite_status
