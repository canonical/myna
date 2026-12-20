#!/bin/bash
# Lab probe: the captions window as it ships on KDE and Xfce, started by
# myna-hud-host beside the HUD. Push myna-config:myna-hud-host, myna-hud,
# myna-captions, fake-daemon.py, pointer.py and desktop-lib.sh (and on
# Plasma libgtk4-layer-shell.so.0 when the image lacks it).
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
fake_daemon || exit 1
pointer || exit 1
"$APP" >/dev/null 2>&1 & up "$APP" || exit 1
click_app
MYNA_HUD_BINARY=$PWD/myna-hud MYNA_CAPTIONS_BINARY=$PWD/myna-captions ./myna-hud-host > out/host.log 2>&1 & host=$!
say 2 ""; up aptions || { cat out/host.log; exit 1; }; sleep 1
echo "captions run as: $(pgrep -a -x myna-captions | cut -d' ' -f2-)"
# Plasma lists a layer-shell surface apart from the window stack: there it
# is above every window by the protocol, so being listed is the check (the
# screenshot shows it).
captions_on_top() {
    if [ "$LAB_DESKTOP" = kde ]; then wins | grep -qi aptions; else wins | tail -1 | grep -qi aptions; fi
}
captions_gone() { ! wins | grep -qi aptions; }
captions_stopped() { ! pgrep -x myna-captions >/dev/null; }
expect "shown: the app keeps focus" app_active
wins; shot 1-shown
click_app
expect "app clicked: the app is active" app_active
expect "app clicked: captions stay on top" captions_on_top
shot 2-app-clicked
say 99 ""; sleep 1.5
expect "words gone: the window goes" captions_gone
say 2 ""; sleep 2
expect "words back: the app keeps focus" app_active
shot 3-back
kill $host; wait $host 2>/dev/null; sleep 1
expect "host stopped: captions stop" captions_stopped
pkill -f fake-daemon.py; pkill -9 -x "$APP"; sudo pkill -f pointer.py
verdict
