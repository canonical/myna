#!/bin/bash
# Lab probe: the pill dims under the pointer on an X11 host (Xfce), where the
# HUD host and not the shell extension draws it. A fake daemon says
# "recording", a real pointer is moved over the pill and away, and the pill's
# pixels are compared in three shots. Push myna-hud, myna-config:myna-hud-host,
# fake-daemon.py, pointer.py and desktop-lib.sh. Plasma Wayland has no such
# host yet (hud-hover-dim-on-layer-shell), so there it only reports.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
mkdir -p out
[ "$LAB_DESKTOP" = kde ] && { echo "Plasma Wayland: the layer-shell host does not dim the pill (hud-hover-dim-on-layer-shell)"; exit 0; }
fake_daemon || exit 1
pointer || exit 1
MYNA_HUD_BINARY=$(hud_binary) || exit 1
MYNA_HUD_BINARY=$MYNA_HUD_BINARY ./myna-hud-host > out/host.log 2>&1 & host=$!
D=com.canonical.Myna.Dictation
state() { gdbus call --session -d $D -o /com/canonical/Myna/Dictation -m $D.Draft "$1" "" "" >/dev/null; }
pill() { xdotool search --onlyvisible --name '^myna-hud$' 2>/dev/null | head -1; }
state recording
for _ in $(seq 60); do [ -n "$(pill)" ] && break; sleep 0.25; done
w=$(pill); [ -n "$w" ] || { echo "no pill"; cat out/host.log; exit 1; }
sleep 1.5
eval "$(xdotool getwindowgeometry --shell "$w")"
echo "pill at $X,$Y ${WIDTH}x$HEIGHT"
# Mean brightness of the pill's pixels, 0 to 1.
bright() { import -window root -crop "${WIDTH}x$HEIGHT+$X+$Y" +repage "out/$1.png"; convert "out/$1.png" -colorspace Gray -format '%[fx:mean]' info:; }
m "move 5 5"; sleep 1
away=$(bright away)
m "move $((X + WIDTH / 2)) $((Y + HEIGHT / 2))"; sleep 1
over=$(bright over)
m "move 5 5"; sleep 1
back=$(bright back)
echo "brightness: away=$away over=$over back=$back"
differs() { python3 -c "import sys; sys.exit(0 if abs($1 - $2) > 0.04 else 1)"; }
same() { ! differs "$1" "$2"; }
expect "over the pill it dims (the desktop shows through)" differs "$away" "$over"
expect "pointer away again: it is back" same "$away" "$back"
state idle; sleep 1
kill $host; wait $host 2>/dev/null
pkill -f fake-daemon.py; sudo pkill -f pointer.py
verdict
