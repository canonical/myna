#!/bin/bash
# Lab probe (--snapshot rig): what the captions box shows of the setups the
# daemon publishes. A fake daemon sets the Captions property.
#  1. two setups at once: the box is titled by the one with words, and by
#     the other when only that one has words
#  2. closing a tab: the player stops, the last words stay a while, then the
#     box fades; the player plays again and the box returns
# Push myna-captions, fake-daemon.py, atspi-labels.py and desktop-lib.sh.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
# GNOME's session variables live in the user manager, not in this shell.
for v in DISPLAY WAYLAND_DISPLAY XAUTHORITY; do
    [ -n "${!v}" ] || { x=$(systemctl --user show-environment | sed -n "s/^$v=//p"); [ -z "$x" ] || export "$v=$x"; }
done
[ "$LAB_DESKTOP" = kde ] || export GDK_BACKEND=x11
export GTK_A11Y=atspi
systemctl --user stop snap.myna.myna.service 2>/dev/null
fake_daemon || exit 1
set_captions() { gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Set "$1" >/dev/null; }
cap() { # id name source stream playing text
    printf '{"id":"%s","name":"%s","source":"%s","stream":"%s","status":"listening","text":"%s","stable":%s,"playing":%s,"overlay":true,"turns":[]}' \
        "$1" "$2" "$3" "$4" "$6" "${#6}" "$5"
}
two() { printf '{"captions":[%s,%s]}' "$1" "$2"; }
FAIL=0
check() { if [ "$2" = 0 ]; then echo "PASS: $1"; else echo "FAIL: $1"; FAIL=1; fi; }
labels() { python3 atspi-labels.py captions 2>/dev/null; }
title_is() { labels | grep -qx "$1"; }
words_are() { labels | grep -q "$1"; }
box_up() { wins | grep -qi captions; }
box_gone() { ! box_up; }
box_up_with() { box_up && words_are "$1"; }
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" true "Words of the first.")" "$(cap b "Talk B" Mpv "second video" true "Words of the second.")")"
./myna-captions > out/captions.log 2>&1 &
up captions || { cat out/captions.log; exit 1; }
sleep 2; shot 1-both 2>/dev/null
title_is 'Talk A'; check "two setups playing: the box is titled by the first" $?
words_are 'Words of the first'; check "and the words are the first's" $?
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" false "")" "$(cap b "Talk B" Mpv "second video" true "Words of the second.")")"
sleep 2; shot 2-second 2>/dev/null
title_is 'Talk B'; check "only the second has words: the box is titled by the second" $?
words_are 'Words of the second'; check "and the words are the second's" $?
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" false "")" "$(cap b "Talk B" Mpv "second video" false "Words of the second.")")"
sleep 2; shot 3-paused 2>/dev/null
box_up_with 'Words of the second'; check "the tab closes: the last words stay" $?
sleep 6; shot 4-faded 2>/dev/null
box_gone; check "and after the pause the box is gone" $?
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" false "")" "$(cap b "Talk B" Mpv "second video" true "Words of the second.")")"
up captions; sleep 1; shot 5-back 2>/dev/null
box_up; check "the player plays again: the box returns" $?
pkill -x myna-captions; pkill -f fake-daemon.py
exit $FAIL
