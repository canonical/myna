#!/usr/bin/env bash
# snapshot: dictation
# shard: 3
# The Captions tab's look rows, its Caption Window button and the
# Diagnostics tab, driven the way a person drives them, against the real
# daemon and snapd of the snapshot.
#
#   1. Background Opacity moves with the keyboard and lands in the store;
#      Fade When Paused lands; the Font and Background Tint buttons open
#      their dialogs and Escape closes them; Reset Appearance takes the
#      stored look away again (the fade choice stays, it is not the look)
#   2. where the shell draws the captions (GNOME) there is no Caption Window
#      button and the Announce switch is there; elsewhere the button is
#      greyed, saying to turn on a setup, until a captions setup is on, and
#      then opens the caption window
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
    waitfor:Diagnostics "tab:Captions" "waitfor:Appearance" "waitfor:Edit Setups" \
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

step 2 "the Caption Window button, or the shell's overlay"
if [ "$DESKTOP" = gnome ]; then
    shot --polkit allow \
        waitfor:Diagnostics "tab:Captions" "waitfor:Edit Setups" "gone:Show Captions" \
        "waitfor:Announce finished sentences@$SW" "click:Announce finished sentences@$SW" \
        "$(poll "$(stored captions-announce true)")" shot:$S/06-gnome.png \
        || { echo "the GNOME Captions tab failed" >&2; FAILED=1; }
    assert_on "no caption window was opened" '! pgrep -x myna-captions'
    assert_on "Announce finished sentences is stored" "$(stored captions-announce true)"
else
    shot --polkit allow \
        waitfor:Diagnostics "tab:Captions" "waitfor:Caption Window" \
        "disabled:Caption Window@$BTN" "waitfor:Turn on a setup below to show its words" \
        shot:$S/06-window-waits.png \
        "click:Add Setup" "popclick:Caption a video or call@$BTN" \
        "waitfor:Delete Setup" "click:Back" "waitfor:Edit Setups" \
        "waitfor:Use Caption a video or call@$SW" "disabled:Caption Window@$BTN" \
        "click:Use Caption a video or call@$SW" \
        "enabled:Caption Window@$BTN" "waitfor:Shows the words of the setups that are on" \
        "click:Caption Window@$BTN" "$(poll 'pgrep -x myna-captions')" wait:3 shot:$S/07-window.png \
        "click:Use Caption a video or call@$SW" "disabled:Caption Window@$BTN" \
        || { echo "Show Captions failed" >&2; FAILED=1; }
    assert_on "the caption window process is up" 'pgrep -x myna-captions'
    # Mapped on screen only once words play: the `setups` suite asserts it.
    on 'pkill -x myna-captions; true' >/dev/null 2>&1
fi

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
    '! grep -v "Theme parser error" myna-shot/out/app.log | grep -E "CRITICAL|-WARNING|\*\* *\("'
suite_status
