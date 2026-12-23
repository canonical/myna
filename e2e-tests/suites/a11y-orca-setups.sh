#!/usr/bin/env bash
# snapshot: installed
# shard: 16
# What Orca says in the Dictation setups list and a setup's editor, by
# keyboard: the controls are spoken with their names, roles and states, and
# Return on the first setup opens its editor, announced by the setup's name.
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
    QUIET="sh:bash -c \". \$HOME/myna-shot/dictation-lib.sh; session_env; orca_quiet\"" ESC="sh:xdotool key Escape" TAB="sh:xdotool key Tab" RET="sh:xdotool key Return" SNAP_SHOT=1
else
    # shellcheck disable=SC2016 # expands in the VM
    QUIET='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; session_env; orca_quiet"'
    # shellcheck disable=SC2016 # expands in the VM
    ESC='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key escape"' TAB='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key tab"' RET='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key enter"' SNAP_SHOT=''
fi
# What Orca says depends on its version: 46 on noble, 50 after.
if [ "$REL" = noble ]; then
    LIST="List with 5 items." SAID_SWITCH="Sounds on start, stop and error checked." PANEL="As spoken panel." SECTION="1. Input."
else
    LIST="List with 4 items" SAID_SWITCH="Sounds on start, stop and error on switch." PANEL="As spoken grouping" SECTION="1. Input grouping"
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

# One Settings run: 12 Tabs through the setups list, then Return on the
# focused row and 8 more through the editor.
tabs 12; T1=("${TABS[@]}")
tabs 8; T2=("${TABS[@]}")
shotstep 10-setups; S1=("${SHOTSTEP[@]}"); shotstep 11-editor; S2=("${SHOTSTEP[@]}")
shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${T1[@]}" "${S1[@]}" \
    "$RET" "waitfor:Delete Setup" wait:2 "${T2[@]}" "${S2[@]}"
# shellcheck disable=SC2016 # expands in the VM
on '. myna-shot/dictation-lib.sh; session_env; orca_quit'
assert_on "Orca spoke" "grep -aq 'Screen reader on' $LOG"
on "sed \"s/{.*//\" $LOG | grep -a 'SPEECH OUTPUT' > myna-shot/out/orca-speech.txt"
# What Orca said, as one line: it splits a phrase into utterances on some
# desktops (Orca 50 says 'Next' then 'button.').
on '. myna-shot/dictation-lib.sh; orca_said myna-shot/out/orca-speech.txt > myna-shot/out/orca-said.txt'
on 'cat myna-shot/out/orca-speech.txt' | sed 's/^/  | /'
assert_spoke "the setups list is a list" "$LIST"
assert_spoke "a switch is spoken with its state" "$SAID_SWITCH"
assert_spoke "the shortcut button says what it does" "Press a keyboard shortcut for dictation."
assert_spoke "a combo box is named" "When to transcribe combo box"
assert_spoke "the add button says it is a toggle, not pressed" "Add Setup toggle button not pressed."
assert_spoke "Return opens the setup, announced by its name" "$PANEL"
assert_spoke "the editor's first section is announced" "$SECTION"
assert_spoke "a step's control names its role and what it picks" "Default microphone, source, choose another toggle button not pressed."
suite_status
