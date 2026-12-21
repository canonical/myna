#!/usr/bin/env bash
# snapshot: installed
# desktops: xubuntu
# shard: 3
# What Orca says in the Dictation setups list and a setup's editor, by
# keyboard: the controls are spoken with their names, roles and states, and
# Return on the first setup opens its editor, announced by the setup's name.
# Same rig as a11y-orca.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LOG=myna-shot/out/orca.log
# spoke "text": Orca said exactly this string since the log began.
spoke() { on "grep -aqF \"SPEECH OUTPUT: '$1'\" $LOG"; }
assert_spoke() {
    if spoke "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1 (Orca never said '$2')"; FAILED=1; fi
}
# TABS=(...): N Tab presses, a second apart for Orca to speak.
tabs() { TABS=(); local i; for ((i = 0; i < $1; i++)); do TABS+=("sh:xdotool key Tab" wait:1); done; }

echo "-- 0. Orca runs in the session with its debug log"
PROXY=$(apt_proxy)
assert_on "Orca is installed" "command -v orca || { sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq ${PROXY:+-o Acquire::http::Proxy=$PROXY} orca; }"
on 'mkdir -p myna-shot/out'
# shellcheck disable=SC2016 # expands in the VM
on '. myna-shot/dictation-lib.sh; session_env; (setsid orca --replace --debug --debug-file="$HOME/myna-shot/out/orca.log" >myna-shot/out/orca.out 2>&1 </dev/null &)'
assert_on "Orca speaks" "for _ in \$(seq 30); do grep -aq 'Screen reader on' $LOG && exit 0; sleep 1; done; exit 1"

# One Settings run: 12 Tabs through the setups list, then Return on the
# focused row and 8 more through the editor.
tabs 12; T1=("${TABS[@]}")
tabs 8; T2=("${TABS[@]}")
shot --polkit allow "waitfor:Add Setup" wait:2 "${T1[@]}" shot:shots/a11y-orca/10-setups.png \
    "sh:xdotool key Return" "waitfor:Delete Setup" wait:2 "${T2[@]}" shot:shots/a11y-orca/11-editor.png
on "sed \"s/{.*//\" $LOG | grep -a 'SPEECH OUTPUT' > myna-shot/out/orca-speech.txt"
on 'cat myna-shot/out/orca-speech.txt' | sed 's/^/  | /'
assert_spoke "the setups list is a list" "List with 5 items."
assert_spoke "a switch is spoken with its state" "Sounds on start, stop and error checked."
assert_spoke "the shortcut button says what it does" "Press a keyboard shortcut for dictation."
assert_spoke "a combo box is named" "When to transcribe combo box."
assert_spoke "the add button says it is a toggle, not pressed" "Add Setup toggle button not pressed."
assert_spoke "Return opens the setup, announced by its name" "As spoken panel."
assert_spoke "the editor's first section is announced" "1. Input."
assert_spoke "a step's control names its role and what it picks" "Default microphone, source, choose another toggle button not pressed."
suite_status
