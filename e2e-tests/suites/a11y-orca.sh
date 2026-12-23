#!/usr/bin/env bash
# snapshot: bare
# shard: 11
# What Orca says on the first-run screens, with the keyboard only. Orca runs
# in the session with its debug log on, Settings on the real display, keys
# from xdotool; the assertions read the SPEECH OUTPUT lines. Xfce is where
# the display is X11, so xdotool reaches Orca's key handling; a Wayland
# session needs the virtual keyboard instead (not done).
#
#   1. Welcome: Tab reaches Next, which Orca speaks as a button with its
#      description; Return opens Install components, announced by its
#      title; Back and Install all components are spoken by name (the
#      install is not run)
#
# Speech is read from out/orca.log; the whole log is kept in the artifacts.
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
if [ "$REL" = noble ]; then ROLE='push button' LAST=2; else ROLE=button LAST=3; fi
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

# One Settings run: each shot call starts its own, with a fresh focus.
echo "-- 1. Welcome, then Install components, by keyboard"
T1=() T2=()
tabs 1; T1=("${TABS[@]}")
tabs "$LAST"; T2=("${TABS[@]}")
shotstep 01-welcome; S1=("${SHOTSTEP[@]}"); shotstep 02-components; S2=("${SHOTSTEP[@]}")
shot --polkit allow "waitfor:Next@$BTN" "$ESC" active wait:2 "${T1[@]}" "${S1[@]}" \
    "$RET" "waitfor:Install all components" wait:2 "${T2[@]}" "${S2[@]}"
# shellcheck disable=SC2016 # expands in the VM
on '. myna-shot/dictation-lib.sh; session_env; orca_quit'
assert_on "Orca spoke" "grep -aq 'Screen reader on' $LOG"
on "sed \"s/{.*//\" $LOG | grep -a 'SPEECH OUTPUT' > myna-shot/out/orca-speech.txt"
# What Orca said, as one line: it splits a phrase into utterances on some
# desktops (Orca 50 says 'Next' then 'button.').
on '. myna-shot/dictation-lib.sh; orca_said myna-shot/out/orca-speech.txt > myna-shot/out/orca-said.txt'
on 'cat myna-shot/out/orca-speech.txt' | sed 's/^/  | /'
assert_spoke "Next is spoken as a button" "Next $ROLE."
assert_spoke "and says what it does" "Continue to the next onboarding step."
assert_spoke "the next screen is announced by its title" "Install components"
assert_spoke "its Back button is a named button" "Back $ROLE."
assert_spoke "the install button says what it is" "Install all components $ROLE."
assert_on "and its size is read after it" "grep -aE \"SPEECH OUTPUT: '[0-9]+.{1,2}MB[.]?'\" $LOG"
suite_status
