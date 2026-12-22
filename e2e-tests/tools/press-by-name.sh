#!/usr/bin/env bash
# Press the showing button NAME as a screen reader user would: by its
# AT-SPI action, else (the shell's St buttons have none) by giving it the
# keyboard focus and pressing Enter on the virtual keyboard.
#
#   press-by-name.sh NAME
set -u
here=$(cd "$(dirname "$0")" && pwd)
name=$1
python3 -I "$here/atspi-press.py" "$name" && exit 0
fifo=$here/keys.fifo
rm -f "$fifo"
mkfifo "$fifo"
# shellcheck disable=SC2024 # the log is the user's on purpose
sudo setsid python3 "$here/uinput-keys.py" "$fifo" > "$here/out/uinput-press.log" 2>&1 < /dev/null &
for _ in $(seq 200); do grep -qx ready "$here/out/uinput-press.log" 2>/dev/null && break; sleep 0.1; done
grep -qx ready "$here/out/uinput-press.log" || { cat "$here/out/uinput-press.log"; exit 1; }
sleep 0.5
# A session that has just started shows the Activities overview, which takes
# every key for its search: leave it first.
# shellcheck disable=SC2016 # expands in the inner shell
timeout 5 sh -c 'echo escape > "$1"' sh "$fifo"
sleep 1
python3 -I "$here/atspi-press.py" --focus "$name" || exit 1
sleep 0.3
# shellcheck disable=SC2016 # expands in the inner shell
timeout 5 sh -c 'echo enter > "$1"' sh "$fifo"
echo "focused $name and pressed Enter"
