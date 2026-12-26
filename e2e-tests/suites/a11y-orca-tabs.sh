#!/usr/bin/env bash
# snapshot: installed
# shard: 16
# What Orca says on the Captions and Transcribe pages and the Add Step page,
# by keyboard, with the names, roles and help each one carries.
# Same rig as a11y-orca. Three independent Settings runs, one per page; each
# wrapper (a11y-orca-tabs-transcribe, -add-step) takes one so the three run in
# different shards: ORCA_TABS_RUNS names the pages, this suite's default is
# the Captions one.
set -uo pipefail
ORCA_TABS_RUNS=${ORCA_TABS_RUNS:-captions}
has_run() { case " $ORCA_TABS_RUNS " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }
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
assert_on "Orca is installed" "command -v orca || { $(apt_refresh_install orca); }"
on 'mkdir -p myna-shot/out'
# shellcheck disable=SC2016 # expands in the VM
assert_on "Orca starts with its debug log" '. myna-shot/dictation-lib.sh; orca_start'
# Orca's debug file is buffered: its first line can come long after it spoke,
# so wait for the process now and read the file once Orca has quit.
assert_on "Orca runs" "for _ in \$(seq 30); do pgrep -u \$(id -u) -x orca >/dev/null && exit 0; sleep 1; done; exit 1"
assert_on "Orca is ready to hear the keys" ". myna-shot/dictation-lib.sh; orca_ready"

# Three Settings runs, keys only. The view switcher is one Tab stop, 25 Tabs
# in; Right steps to the next page and Return opens it. The third run opens
# the first setup's editor and its Add Step button, 5 Tabs in.
tabs 25; V1=("${TABS[@]}"); tabs 14; V2=("${TABS[@]}")
tabs 12; E1=("${TABS[@]}"); tabs 5; E2=("${TABS[@]}"); tabs 20; E3=("${TABS[@]}")
shotstep 17-captions; S1=("${SHOTSTEP[@]}"); shotstep 18-transcribe; S2=("${SHOTSTEP[@]}"); shotstep 19-add-step; S3=("${SHOTSTEP[@]}")
has_run captions && shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${V1[@]}" "$RIGHT" wait:2 "$RET" wait:3 "$QUIET" "${V2[@]}" "${S1[@]}"
has_run transcribe && shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${V1[@]}" "$RIGHT" "$QUIET" "$RIGHT" wait:2 "$RET" wait:3 "$QUIET" "${V2[@]}" "${S2[@]}"
has_run add-step && shot --polkit allow "waitfor:Add Setup" "$ESC" active wait:2 "${E1[@]}" "$RET" "waitfor:Delete Setup" wait:2 "${E2[@]}" "$RET" wait:3 "$QUIET" "${E3[@]}" "${S3[@]}"
# shellcheck disable=SC2016 # expands in the VM
on '. myna-shot/dictation-lib.sh; session_env; orca_quit'
assert_on "Orca spoke" "grep -aq 'Screen reader on' $LOG"
on "sed \"s/{.*//\" $LOG | grep -a 'SPEECH OUTPUT' > myna-shot/out/orca-speech.txt"
# What Orca said, as one line: it splits a phrase into utterances on some
# desktops (Orca 50 says 'Next' then 'button.').
on '. myna-shot/dictation-lib.sh; orca_said myna-shot/out/orca-speech.txt > myna-shot/out/orca-said.txt'
on 'cat myna-shot/out/orca-speech.txt' | sed 's/^/  | /'
has_run captions && assert_spoke "the Captions page tab is named" "Captions page tab."
has_run captions && assert_spoke "the captions setups say there are none" "No setups yet."
has_run captions && assert_spoke "a slider names its value" "Background Opacity horizontal slider"
has_run captions && assert_spoke "a switch says what it does" "The words fade a few seconds after the sound stops."
# Orca 46 on noble stops before the page's last rows.
[ "$REL" = noble ] || ! has_run captions || assert_spoke "a spin button names its value" "Scrollback spin button 50000."
[ "$REL" = noble ] || ! has_run captions || assert_spoke "the reset says what it does" "Back to the built-in look."
has_run transcribe && assert_spoke "the Transcribe page tab is named" "Transcribe page tab."
has_run transcribe && assert_spoke "Transcribe says what it takes" "Audio or video."
has_run transcribe && assert_spoke "Transcribe offers a file chooser" "Choose File…"
has_run add-step && assert_spoke "the Add Step page is announced by its name" "Add Step"
has_run add-step && assert_spoke "the step search is an entry" "Search steps entry."
has_run add-step && assert_spoke "a step is named in its heading group" "Tidy up speech."
has_run add-step && assert_spoke "a step that is not installed offers Install, named for it" "Install Tidy up speech $BUTTON."
has_run add-step && assert_spoke "the way to the add-ons is announced" "Manage Plugins."
suite_status
