#!/usr/bin/env bash
# snapshot: installed
# shard: 12
# What Orca says in Record Shortcut, Diagnostics and the output menu of a
# setup, by keyboard, with the names, roles and help each one carries.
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
    QUIET="sh:bash -c \". \$HOME/myna-shot/dictation-lib.sh; session_env; orca_quiet\"" RIGHT="sh:xdotool key Right" ESC="sh:xdotool key Escape" TAB="sh:xdotool key Tab" RET="sh:xdotool key Return" SNAP_SHOT=1
else
    # shellcheck disable=SC2016 # expands in the VM
    RIGHT='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key right"'
    # shellcheck disable=SC2016 # expands in the VM
    QUIET='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; session_env; orca_quiet"'
    # shellcheck disable=SC2016 # expands in the VM
    ESC='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key escape"' TAB='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key tab"' RET='sh:bash -c ". $HOME/myna-shot/dictation-lib.sh; key enter"' SNAP_SHOT=''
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

# Three Settings runs, keys only. Tab counts are from the window's start.
# 1: Set up on the shortcut row opens Record Shortcut. 2: the view switcher is
# one Tab stop, 25 Tabs in, and Right steps through its pages to Diagnostics.
# 3: the first setup's editor, 10 Tabs to Add Output, whose Return opens the
# output menu.
tabs 1; R1=("${TABS[@]}")
tabs 25; D1=("${TABS[@]}"); tabs 10; D2=("${TABS[@]}")
tabs 12; O1=("${TABS[@]}"); tabs 10; O2=("${TABS[@]}"); tabs 3; O3=("${TABS[@]}")
shotstep 14-record-shortcut; S1=("${SHOTSTEP[@]}"); shotstep 15-diagnostics; S2=("${SHOTSTEP[@]}"); shotstep 16-output-menu; S3=("${SHOTSTEP[@]}")
shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${R1[@]}" "$RET" wait:3 "$QUIET" "${S1[@]}"
shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${D1[@]}" "$RIGHT" "$QUIET" "$RIGHT" "$QUIET" "$RIGHT" "$QUIET" "$RET" wait:3 "$QUIET" "${D2[@]}" "${S2[@]}"
shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${O1[@]}" "$RET" "waitfor:Delete Setup" wait:2 "${O2[@]}" "$RET" wait:3 "$QUIET" "${O3[@]}" "${S3[@]}"
# shellcheck disable=SC2016 # expands in the VM
on '. myna-shot/dictation-lib.sh; session_env; orca_quit'
assert_on "Orca spoke" "grep -aq 'Screen reader on' $LOG"
on "sed \"s/{.*//\" $LOG | grep -a 'SPEECH OUTPUT' > myna-shot/out/orca-speech.txt"
# What Orca said, as one line: it splits a phrase into utterances on some
# desktops (Orca 50 says 'Next' then 'button.').
on '. myna-shot/dictation-lib.sh; orca_said myna-shot/out/orca-speech.txt > myna-shot/out/orca-said.txt'
on 'cat myna-shot/out/orca-speech.txt' | sed 's/^/  | /'
assert_spoke "Record Shortcut can be cancelled, and says what that does" "Cancel $BUTTON."
assert_spoke "Record Shortcut explains itself" "Keep the shortcut as it was."
assert_spoke "Record Shortcut asks for the keys" "Press a shortcut…"
assert_spoke "the view switcher names each page as a tab" "Diagnostics page tab."
assert_spoke "Diagnostics is announced by its name" "About and Diagnostics"
assert_spoke "the refresh button says what it does" "Check this computer, Myna and every model again."
assert_spoke "the copy button says it is privacy safe" "Copies a privacy-safe diagnostic report to the clipboard."
# Orca 46 never reaches the report text on noble.
[ "$REL" = noble ] || assert_spoke "the report says it is read only and privacy safe" "Read-only privacy-safe diagnostic text."
# The clipboard row reads "Turn On Copying" while its host is off (the GNOME
# extension) and "Copy to the clipboard" once it is on, as on stonking.
if spoke "Turn On Copying $BUTTON" >/dev/null 2>&1; then
    assert_spoke "the output menu offers copying" "Turn On Copying $BUTTON."
else
    assert_spoke "the output menu offers copying" "Copy to the clipboard $BUTTON."
fi
assert_spoke "the output menu offers reading aloud, with what it does" "Read aloud, Spoken out loud, so people nearby can hear it $BUTTON."
assert_spoke "the output menu offers a new file" "Save to a New File… $BUTTON."
assert_spoke "the output menu offers an existing file" "Add to an Existing File… $BUTTON."
suite_status
