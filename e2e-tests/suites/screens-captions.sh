#!/usr/bin/env bash
# snapshot: dictation
# shard: 28
# The Captions tab's look rows, the absence of a Show Captions button and the
# Diagnostics tab, driven the way a person drives them, against the real
# daemon and snapd of the snapshot.
#
#   1. Background Opacity moves with the keyboard and lands in the store;
#      Fade When Paused lands; the Font and Background Tint buttons open
#      their dialogs and Escape closes them; Reset Appearance takes the
#      stored look away again (the fade choice stays, it is not the look)
#   2. no desktop has a button to show captions: they come and go with
#      the stream
#   3. Diagnostics names the installed versions of Myna and its models,
#      Refresh and Copy are named and work, and nothing is unnamed
#   4. Settings printed no critical or warning
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

S=shots/screens-captions
# shellcheck disable=SC2016 # expands in the VM
KEYFILE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
REPORT='Diagnostic report@text'
SW=switch
[ "$REL" != noble ] || SW='check box'
step() { echo "-- $1. $2"; }
stored() { printf 'grep -qFx "%s=%s" %s' "$1" "$2" "$KEYFILE"; }
unset_key() { printf '! grep -q "^%s=" %s' "$1" "$KEYFILE"; }
version_of() { on "snap list $1 | awk 'NR==2 {print \$2}'"; }

MYNA=$(version_of myna)
PARAKEET=$(version_of myna-parakeet)
echo "versions: myna $MYNA, parakeet $PARAKEET"

step 1 "the look rows"
shot --polkit allow \
    waitfor:Diagnostics "tab:Captions" "waitfor:Appearance" "waitfor:Setups" \
    "waitfor:Font@$BTN" "waitfor:Background Opacity@slider" "waitfor:Background Tint@$BTN" \
    "waitfor:Fade When Paused@$SW" "waitfor:Reset Appearance@$BTN" unnamed shot:$S/01-captions.png \
    "click:Background Opacity@slider" key:Home "$(poll "$(stored captions-opacity 0)")" \
    key:Right key:Right key:Right "$(poll "$(stored captions-opacity 3)")" shot:$S/02-opacity.png \
    "click:Fade When Paused@$SW" "$(poll "$(stored captions-fade-on-pause false)")" \
    "click:Font@$BTN" "waitfor:Captions Font" shot:$S/03-font.png key:Escape "gone:Captions Font" \
    "click:Background Tint@$BTN" "waitfor:Captions Tint" shot:$S/04-tint.png key:Escape "gone:Captions Tint" \
    "$(poll "$(stored captions-opacity 3)")" \
    "click:Reset Appearance@$BTN" \
    "$(poll "$(unset_key captions-opacity)")" \
    shot:$S/05-reset.png \
    || { echo "the look rows failed" >&2; FAILED=1; }
assert_on "Reset took the opacity out of the store" "$(unset_key captions-opacity)"
# Fade is a behaviour, not the look: Reset Appearance leaves it as chosen.
assert_on "Reset leaves the fade choice as it was" "$(stored captions-fade-on-pause false)"
assert_on "Escape on the font and tint dialogs stored no font or tint" \
    "$(unset_key captions-font) && $(unset_key captions-tint)"

step 2 "no button to show captions: they come with the stream"
shot --polkit allow \
    waitfor:Diagnostics "tab:Captions" "waitfor:Setups" "gone:Show Captions" \
    "gone:Caption Window" shot:$S/06-captions-tab.png \
    || { echo "the Captions tab failed" >&2; FAILED=1; }
# Nothing plays here: the window, started with the session off GNOME, stays
# hidden. The `setups` suite plays words and sees it come.
# shellcheck disable=SC2016 # expands in the VM
assert_on "no caption window shows without words" \
    '! DISPLAY=${DISPLAY:-:0} xdotool search --onlyvisible --name "^Captions" 2>/dev/null | grep -q .'

step 3 "Diagnostics"
shot --polkit allow \
    waitfor:Diagnostics "tab:Diagnostics" \
    "waittext:$REPORT=$MYNA" "waittext:$REPORT=$PARAKEET" "waittext:$REPORT=Connected" \
    "waitfor:Refresh diagnostics" "waitfor:Copy diagnostics" unnamed shot:$S/08-diagnostics.png \
    "click:Refresh diagnostics" "enabled:Refresh diagnostics" "waittext:$REPORT=$MYNA" \
    "click:Copy diagnostics" shot:$S/09-copied.png \
    "key:Escape" "waitfor:Refresh diagnostics" \
    || { echo "Diagnostics failed" >&2; FAILED=1; }

step 4 "Settings printed no critical or warning"
assert_on "app.log has no GTK or GLib critical or warning" \
    '. myna-shot/dictation-lib.sh; app_log_clean myna-shot/out/app.log'
suite_status
