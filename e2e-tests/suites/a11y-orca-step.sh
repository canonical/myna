#!/usr/bin/env bash
# snapshot: dictation
# shard: 13
# requires: E2E_TEXT_SNAP E2E_TEXT_COMP
# What Orca says on a step's settings page and its Advanced group, by keyboard,
# with the tree's myna-text installed (the rig of step-settings).
# Same rig as a11y-orca.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LOG=myna-shot/out/orca.log
# Orca must see Settings, so it runs on the session's own display. On Xfce
# that is X11 and xdotool sends the keys; on GNOME and Plasma it is Xwayland,
# and the keys come from the virtual keyboard (uinput) so the compositor
# hands them to Orca. A Wayland root window cannot be photographed, so only
# Xfce takes screenshots.
SHOT_DISPLAY=real
if [ "$DESKTOP" = xubuntu ]; then
    QUIET="sh:bash -c \". \$HOME/myna-shot/dictation-lib.sh; session_env; orca_quiet\"" ESC="sh:xdotool key Escape" DOWN="sh:xdotool key Down" TAB="sh:xdotool key Tab" RET="sh:xdotool key Return" SNAP_SHOT=1
else
    # shellcheck disable=SC2016 # expands in the VM
    QUIET='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; session_env; orca_quiet"'
    # shellcheck disable=SC2016 # expands in the VM
    ESC='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key escape"' DOWN='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key down"' TAB='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key tab"' RET='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key enter"' SNAP_SHOT=''
fi
# What Orca says depends on its version: 46 on noble, 50 after.
if [ "$REL" = noble ]; then
    BUTTON="push button"
else
    BUTTON="button"
fi
# shotstep NAME: the screenshot step, where the desktop allows one.
shotstep() { SHOTSTEP=(); [ -z "$SNAP_SHOT" ] || SHOTSTEP=("shot:shots/a11y-orca/$1.png"); }
# spoke "text": Orca said this string, its utterances read as one line.
spoke() { on "grep -qF \"$1\" myna-shot/out/orca-said.txt"; }
assert_spoke() {
    local said
    said=$(sed -E 's/[.]( |$)/\1/g' <<< "$2")
    if spoke "$said" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1 (Orca never said '$said')"; FAILED=1; fi
}
# TABS=(...): N Tab presses, each after Orca has spoken the one before.
tabs() { TABS=(); local i; for ((i = 0; i < $1; i++)); do TABS+=("$TAB" "$QUIET"); done; }

LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
PROOF='{"id":"step-proof","name":"Step proof","kind":"dictation","steps":[{"task":"text.cleanup","on":true,"params":{"remove":"um = \n"}}],"outputs":[{"sink":{"kind":"type"}}]}'
echo "-- 0. the tree's myna-text, and a setup with Tidy up speech"
lxc file push "$E2E_TEXT_SNAP" "$VM/root/myna-text.snap"
lxc file push "$E2E_TEXT_COMP" "$VM/root/myna-text+model-disfluency-en.comp"
assert_on "precondition: no text provider is installed" '! snap list myna-text'
assert_on "the tree's myna-text and its tagger are installed" \
    "sudo snap install --dangerous /root/myna-text.snap /root/myna-text+model-disfluency-en.comp"
assert_on "myna-text is connected" "sudo snap connect myna:backend myna-text:provider"
MODELS='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation TextModels'
assert_on "the daemon is restarted on the new connections" \
    "systemctl --user restart snap.myna.myna.service && $LIB && wait_until 30 dictation_state_is idle"
assert_soon "the daemon lists the cleanup step" "$MODELS | grep -q text.cleanup"
assert_on "the setup is stored" "$EDIT add '$PROOF'"
[ "$DESKTOP" = xubuntu ] || assert_on "the virtual keyboard is up" '. myna-shot/dictation-lib.sh; keys_start'
echo "-- 0. Orca runs in the session with its debug log"
PROXY=$(apt_proxy)
assert_on "Orca is installed" "command -v orca || { sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq ${PROXY:+-o Acquire::http::Proxy=$PROXY} orca; }"
on 'mkdir -p myna-shot/out'
# shellcheck disable=SC2016 # expands in the VM
assert_on "Orca starts with its debug log" '. myna-shot/dictation-lib.sh; orca_start'
# Orca's debug file is buffered: its first line can come long after it spoke,
# so wait for the process now and read the file once Orca has quit.
assert_on "Orca runs" "for _ in \$(seq 30); do pgrep -u \$(id -u) -x orca >/dev/null && exit 0; sleep 1; done; exit 1"
assert_on "Orca is ready to hear the keys" ". myna-shot/dictation-lib.sh; orca_ready"

# One Settings run, keys only: the setup (12 Tabs), its Settings button for the
# step (12 more), then in the page the Remove table stays open: Down enters its
# rows, one Tab leaves them for Add, and one more reaches More options, which
# opens onto Caution.
tabs 12; E1=("${TABS[@]}"); tabs 12; E2=("${TABS[@]}"); tabs 2; E3=("${TABS[@]}"); EC=("$DOWN" "$QUIET"); tabs 1; EA=("${TABS[@]}"); tabs 1; E4=("${TABS[@]}"); tabs 2; E5=("${TABS[@]}")
shotstep 20-step-settings; S1=("${SHOTSTEP[@]}")
shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${E1[@]}" "$RET" "waitfor:Delete Setup" wait:2 "${E2[@]}" \
    "$RET" wait:3 "$QUIET" "${E3[@]}" "${EC[@]}" "${EA[@]}" "${E4[@]}" "$RET" wait:2 "$QUIET" "${E5[@]}" "${S1[@]}"
# shellcheck disable=SC2016 # expands in the VM
on '. myna-shot/dictation-lib.sh; session_env; orca_quit'
assert_on "Orca spoke" "grep -aq 'Screen reader on' $LOG"
on "sed \"s/{.*//\" $LOG | grep -a 'SPEECH OUTPUT' > myna-shot/out/orca-speech.txt"
# What Orca said, as one line: it splits a phrase into utterances on some
# desktops (Orca 50 says 'Next' then 'button.').
on '. myna-shot/dictation-lib.sh; orca_said myna-shot/out/orca-speech.txt > myna-shot/out/orca-said.txt'
on 'cat myna-shot/out/orca-speech.txt' | sed 's/^/  | /'
assert_spoke "Settings for a step is announced by the step's name" "Tidy up speech"
assert_spoke "a choice names its role and the model in use" "Model combo box"
assert_spoke "the model's help is spoken" "The model that finds filler words, repeats and false starts."
assert_spoke "the way to the plugins is a button" "Manage Plugins $BUTTON."
assert_spoke "the table of phrases to remove is named" "Remove these"
assert_spoke "a phrase of the table is named by its column" "Remove text"
assert_spoke "one Tab past the rows reaches the table's Add row" "Add Phrase"
assert_spoke "the advanced options are folded under More options" "More options"
assert_spoke "a folded group says so" "collapsed"
assert_spoke "opening More options shows its first option" "Caution"
suite_status
