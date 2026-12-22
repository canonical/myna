#!/usr/bin/env bash
# snapshot: installed
# shard: 13
# What Orca says on Model Settings, by keyboard: from the setups list into the
# first setup, to its model control, whose popover opens Model Settings; the
# page's rows are spoken with names and roles. Same rig as a11y-orca.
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
    ESC="sh:xdotool key Escape" TAB="sh:xdotool key Tab" RET="sh:xdotool key Return" SNAP_SHOT=1
else
    # shellcheck disable=SC2016 # expands in the VM
    ESC='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key escape"' TAB='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key tab"' RET='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key enter"' SNAP_SHOT=''
fi
# shotstep NAME: the screenshot step, where the desktop allows one.
shotstep() { SHOTSTEP=(); [ -z "$SNAP_SHOT" ] || SHOTSTEP=("shot:shots/a11y-orca/$1.png"); }
# spoke "text": Orca said this string, its utterances read as one line.
spoke() { on "grep -qF \"$1\" myna-shot/out/orca-said.txt"; }
assert_spoke() {
    if spoke "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1 (Orca never said '$2')"; FAILED=1; fi
}
# TABS=(...): N Tab presses, a second apart for Orca to speak.
tabs() { TABS=(); local i; for ((i = 0; i < $1; i++)); do TABS+=("$TAB" wait:1); done; }

[ "$DESKTOP" = xubuntu ] || assert_on "the virtual keyboard is up" '. myna-shot/dictation-lib.sh; keys_start'
echo "-- 0. Orca runs in the session with its debug log"
PROXY=$(apt_proxy)
assert_on "Orca is installed" "command -v orca || { sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq ${PROXY:+-o Acquire::http::Proxy=$PROXY} orca; }"
on 'mkdir -p myna-shot/out'
# shellcheck disable=SC2016 # expands in the VM
on '. myna-shot/dictation-lib.sh; session_env; (setsid orca --replace --debug --debug-file="$HOME/myna-shot/out/orca.log" >myna-shot/out/orca.out 2>&1 </dev/null &)'
assert_on "Orca speaks" "for _ in \$(seq 30); do grep -aq 'Screen reader on' $LOG && exit 0; sleep 1; done; exit 1"

# One Settings run, keys only: into the first setup, to the model control,
# its popover, Model Settings, then through the page.
tabs 12; T1=("${TABS[@]}")
tabs "${MODEL_TABS:-14}"; T2=("${TABS[@]}")
tabs "${POP_TABS:-3}"; T3=("${TABS[@]}")
tabs 10; T4=("${TABS[@]}")
shotstep 20-model; S1=("${SHOTSTEP[@]}")
shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${T1[@]}" "$RET" "waitfor:Delete Setup" wait:2 "${T2[@]}" \
    "$RET" wait:2 "${T3[@]}" "$RET" wait:4 "${T4[@]}" "${S1[@]}"
on "sed \"s/{.*//\" $LOG | grep -a 'SPEECH OUTPUT' > myna-shot/out/orca-speech.txt"
on '. myna-shot/dictation-lib.sh; orca_said myna-shot/out/orca-speech.txt > myna-shot/out/orca-said.txt'
on 'cat myna-shot/out/orca-speech.txt' | sed 's/^/  | /'
suite_status
