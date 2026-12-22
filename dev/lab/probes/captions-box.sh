#!/bin/bash
# Lab probe (--snapshot rig): the boxes the captions window shows for the
# setups the daemon publishes. A fake daemon sets the Captions property.
#  1. two setups at once: two windows, each titled "app . stream" and with
#     only its own words; when only one has words, one window
#  2. closing a tab: the player stops, the last words stay a while, then the
#     box fades; the player plays again and the box returns
# The pointer rests in a corner: a box it is near does not fade.
# Plasma and Xfce (GNOME draws the boxes in the shell: gnome-captions-boxes.sh).
# The words are asserted from the screenshot's pixels, not AT-SPI: a label
# the box holds can sit there undrawn. A box shows words when its body holds
# light text on a mostly dark ground (pixels.py).
# Push myna-captions, fake-daemon.py, atspi-labels.py, pixels.py, pointer.py,
# libgtk4-layer-shell.so.0 and desktop-lib.sh.
cd ~/lab || exit 1
export LD_LIBRARY_PATH=$PWD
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
windows() { python3 atspi-labels.py captions --by-window 2>/dev/null; }
# A window whose labels hold the title and the words and not the other's.
box_has() { windows | grep -F -- "$1" | grep -qF -- "$2" && ! windows | grep -F -- "$1" | grep -qF -- "$3"; }
box_count() { [ "$(windows | grep -c .)" = "$1" ]; }
box_up() { wins | grep -qi captions; }
box_gone() { ! box_up; }
# How many captions windows show words in a shot taken now (named $1).
drawn() {
    local n=0 x y w h light dark total
    shot "$1" 2>/dev/null
    while read -r _ x y w h _; do
        read -r light dark total < <(python3 -I pixels.py "out/$1.png" $((x + 24)) $((y + 50)) $((w - 48)) $((h - 62)))
        echo "$1: window $x $y $w $h light $light dark $dark of $total" >> out/drawn.log
        if [ "$light" -ge 300 ] && [ $((dark * 2)) -ge "$total" ]; then n=$((n + 1)); fi
    done < <(wins | grep -i captions)
    echo "$n"
}
words_drawn() { [ "$(drawn "$1")" = "$2" ]; }
words_are() { labels | grep -q "$1"; }
box_up_with() { box_up && words_are "$1"; }
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" true "Words of the first.")" "$(cap b "Talk B" Mpv "second video" true "Words of the second.")")"
pointer || exit 1
m "move 2 2"
host=x11; [ "$LAB_DESKTOP" != kde ] || host=layer-shell
./myna-captions --host "$host" > out/captions.log 2>&1 &
up captions || { cat out/captions.log; exit 1; }
# Words nobody changes fade after a quiet spell (6 s), the window's own
# doing: say them again so the shots see them.
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" true "Words of the first!")" "$(cap b "Talk B" Mpv "second video" true "Words of the second!")")"
sleep 1
words_drawn 1-both 2; check "two setups playing: both boxes draw their words" $?
box_count 2; check "two setups playing: two windows" $?
sleep 7
words_drawn 1b-quiet 0; check "words nobody changes fade from the screen" $?
box_count 2; check "and the boxes stay up" $?
set_captions "$(printf '{"captions":[%s]}' "$(cap b "Talk B" Mpv "second video" true "Words of the second, alone.")")"
sleep 1
words_drawn 1c-one 1; check "the one setup draws its words" $?
box_count 1; check "one setup: one box, with its words" $?
words_are "second, alone"; check "and its words are read" $?
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" true "Words of the first.")" "$(cap b "Talk B" Mpv "second video" true "Words of the second.")")"
sleep 2
box_has "Firefox · first tab" "Words of the first" "Words of the second"; check "one is the first's: its title and only its words" $?
box_has "Mpv · second video" "Words of the second" "Words of the first"; check "one is the second's: its title and only its words" $?
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" false "")" "$(cap b "Talk B" Mpv "second video" true "Words of the second.")")"
sleep 3
words_drawn 2-second 1; check "only the second's words are drawn" $?
box_count 1; check "only the second has words: one window" $?
box_has "Mpv · second video" "Words of the second" "Words of the first"; check "and it is the second's" $?
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" false "")" "$(cap b "Talk B" Mpv "second video" false "Words of the second, last.")")"
sleep 2
box_up_with 'second, last'; check "the tab closes: the last words stay" $?
words_drawn 3-paused 1; check "and they are drawn" $?
sleep 6; shot 4-faded 2>/dev/null
box_gone; check "and after the pause the box is gone" $?
set_captions "$(two "$(cap a "Talk A" Firefox "first tab" true "Words of the first.")" "$(cap b "Talk B" Mpv "second video" true "Words of the second.")")"
up captions; sleep 3
words_drawn 5-back 2; check "both play again: both boxes draw words" $?
box_count 2; check "both play again: both boxes return" $?
set_captions "$(printf '{"captions":[%s]}' "$(cap b "Talk B" Mpv "second video" true "Words of the second, then.")")"
sleep 3
words_drawn 6-first-off 1; check "the second's words are drawn" $?
box_count 1; check "the first setup goes off: only the second's box stays" $?
pkill -x myna-captions; pkill -f fake-daemon.py
exit $FAIL
