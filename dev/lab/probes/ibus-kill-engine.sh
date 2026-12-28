#!/bin/bash
# Lab probe: does SIGKILLing the client that owns the global IBus engine crash
# ibus-daemon? No Myna: ibus-kill-engine.py registers an engine, makes it
# global and kills itself after a delay. Kernel cores of a crashing ibus-daemon
# land in out/. Push, with --snapshot rig: ibus-kill-engine.py dictation-lib.sh field-app.py. Needs
# gir1.2-ibus-1.0 and python3-gi (installed when missing).
cd ~/lab || exit 1
mkdir -p out
python3 -c 'import gi; gi.require_version("IBus", "1.0")' 2>/dev/null ||
    sudo apt-get install -y -qq gir1.2-ibus-1.0 python3-gi >/dev/null 2>&1
XDG_RUNTIME_DIR=/run/user/$(id -u)
export XDG_RUNTIME_DIR
while IFS= read -r line; do
    case $line in DBUS_SESSION_BUS_ADDRESS=* | DISPLAY=* | WAYLAND_DISPLAY=* | XAUTHORITY=*) export "${line?}" ;; esac
done < <(systemctl --user show-environment)
# A focused text field, so IBus has an input context to deliver FocusIn to, as with Myna.
mkdir -p ~/myna-shot/out && cp dictation-lib.sh field-app.py ~/myna-shot/ && chmod +x ~/myna-shot/field-app.py
# shellcheck source=e2e-tests/tools/dictation-lib.sh
source ~/myna-shot/dictation-lib.sh
field_start && field_focus plain; echo "field focused: $(cat "$FIELD_STATE")" | tee out/field.txt
sudo -n sysctl -qw kernel.core_pattern="$PWD/out/core.%e.%p" 2>/dev/null
dpkg-query -W ibus libibus-1.0-5 > out/ibus-pkgs.txt 2>&1
ROUNDS=${ROUNDS:-30}
crashes=0
: > out/rounds.txt
for i in $(seq "$ROUNDS"); do
    pid=$(pgrep -u "$USER" -x ibus-daemon | head -1)
    if [ -z "$pid" ]; then
        ibus-daemon -drx --replace >/dev/null 2>&1
        sleep 2
        pid=$(pgrep -u "$USER" -x ibus-daemon | head -1)
    fi
    sudo -n prlimit --pid "$pid" --core=unlimited:unlimited
    delay=$(((i * 37) % 400))
    timeout 20 python3 ibus-kill-engine.py "$delay" >out/engine-"$i".log 2>&1
    # Myna is restarted by systemd about a second after the kill: the same engine registers again.
    sleep "0.$(((i * 53) % 90 + 10))"
    timeout 20 python3 ibus-kill-engine.py 600 term >out/engine-"$i"b.log 2>&1
    sleep 1.5
    if kill -0 "$pid" 2>/dev/null; then r=alive; else r=CRASHED; crashes=$((crashes + 1)); fi
    echo "round $i delay ${delay}ms ibus-daemon $pid $r" | tee -a out/rounds.txt
done
echo "crashes: $crashes of $ROUNDS" | tee -a out/rounds.txt
sudo -n dmesg | grep -i "ibus.*segfault" > out/segfaults.txt
