#!/usr/bin/env bash
# Press the showing button NAME as a screen reader user would, else click
# where it is: the shell's own buttons have no AT-SPI action.
#
#   press-by-name.sh NAME SCREENSHOT.png
#
# The screenshot only gives the screen size for the pointer's axes.
set -u
here=$(cd "$(dirname "$0")" && pwd)
name=$1
shot=$2
python3 -I "$here/atspi-press.py" "$name" && exit 0
read -r x y < <(python3 -I "$here/atspi-press.py" --at "$name") || exit 1
read -r w h < <(python3 -I -c 'import struct, sys; d = open(sys.argv[1], "rb").read(24); print(*struct.unpack(">II", d[16:24]))' "$shot") || exit 1
fifo=$here/out/pointer.fifo
mkdir -p "$here/out"
rm -f "$fifo"
mkfifo "$fifo"
# shellcheck disable=SC2024 # the log is the user's on purpose
sudo setsid python3 "$here/pointer.py" "$fifo" "$w" "$h" > "$here/out/pointer.log" 2>&1 < /dev/null &
for _ in $(seq 100); do grep -q ready "$here/out/pointer.log" 2>/dev/null && break; sleep 0.1; done
grep -q ready "$here/out/pointer.log" || { cat "$here/out/pointer.log"; exit 1; }
for c in "move $x $y" down up; do echo "$c" > "$fifo"; sleep 0.12; done
echo "clicked $name at $x,$y"
