#!/usr/bin/env bash
# snapshot: installed
# shard: 15
# What Orca says on the Plugins and Past Dictations pages, by keyboard: Return
# on their rows in the Dictation page opens them, and their controls are
# spoken with names, roles and states.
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
    KEEP="Keep a Record not checked." BUTTON="push button"
else
    KEEP="Keep a Record off switch." BUTTON="button"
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

# Two Settings runs, keys only: the Plugins row sits 23 Tabs from the window's
# start, Past Dictations the next one; Return opens the page, Tabs walk it.
tabs 23; T1=("${TABS[@]}")
tabs 14; T2=("${TABS[@]}")
tabs 24; T3=("${TABS[@]}")
tabs 8; T4=("${TABS[@]}")
shotstep 12-plugins; S1=("${SHOTSTEP[@]}"); shotstep 13-past-dictations; S2=("${SHOTSTEP[@]}")
shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${T1[@]}" "$RET" "waitfor:Speech Models" wait:2 "${T2[@]}" "${S1[@]}"
shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${T3[@]}" "$RET" wait:3 "$QUIET" "${T4[@]}" "${S2[@]}"
# shellcheck disable=SC2016 # expands in the VM
on '. myna-shot/dictation-lib.sh; session_env; orca_quit'
assert_on "Orca spoke" "grep -aq 'Screen reader on' $LOG"
on "sed \"s/{.*//\" $LOG | grep -a 'SPEECH OUTPUT' > myna-shot/out/orca-speech.txt"
# What Orca said, as one line: it splits a phrase into utterances on some
# desktops (Orca 50 says 'Next' then 'button.').
on '. myna-shot/dictation-lib.sh; orca_said myna-shot/out/orca-speech.txt > myna-shot/out/orca-said.txt'
on 'cat myna-shot/out/orca-speech.txt' | sed 's/^/  | /'
assert_spoke "the Plugins row is named and says what it holds" "What steps can be added, and the memory models use."
assert_spoke "Return opens the Plugins page, announced by its name" "Plugins"
assert_spoke "the page has a Back button" "Back $BUTTON."
assert_spoke "an installed model offers Remove, named for it" "Remove Whisper $BUTTON."
# Noble's page has more header stops, so the 14 Tabs end before FunASR.
[ "$REL" = noble ] || assert_spoke "a model that is not installed offers Install, named for it" "Install FunASR $BUTTON."
assert_spoke "a model row says its languages" "Languages: English, 中文 +97"
assert_spoke "the Past Dictations row says it keeps nothing" "Not kept."
assert_spoke "Return opens Past Dictations, announced by its name" "Past Dictations"
assert_spoke "the record switch is named with its state" "$KEEP"
assert_spoke "the record switch says what it saves" "Saves what you dictate and its recording on this computer only."
suite_status
