#!/bin/bash
# shellcheck disable=SC2016 # the remote shell expands these
# Lab probe (Plasma Wayland): Escape ends a long step. A fake daemon says a
# step is running; the HUD under myna-hud-host must hold Escape through
# kglobalacceld while it runs, report each physical press to the daemon, and
# give the key back when the step ends. Push myna-hud, myna-config:myna-hud-host,
# fake-daemon.py, kglobalaccel-escape.py, uinput-keys.py, desktop-lib.sh. With
# --snapshot rig and a file `use-snap-hud` pushed too, the HUD is the installed
# snap's, confined, and the host the build's; the snap's own daemon is stopped
# for the fake one. Without it the HUD is the pushed binary, which also
# proves the host's word that it holds Escape (MYNA_HUD_ESCAPE) reaches the pill.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
mkdir -p out
rm -f keys.fifo; mkfifo keys.fifo
# shellcheck disable=SC2024 # the log is the user's
sudo setsid python3 uinput-keys.py keys.fifo > out/uinput.log 2>&1 < /dev/null &
for _ in $(seq 50); do grep -q ready out/uinput.log 2>/dev/null && break; sleep 0.2; done
systemctl --user stop snap.myna.myna.service 2>/dev/null
fake_daemon || exit 1
"$APP" >/dev/null 2>&1 & up "$APP" || exit 1
if [ -f use-snap-hud ]; then
    ./myna-hud-host > out/host.log 2>&1 & host=$!
    echo "HUD: the snap's"
else
    MYNA_HUD_BINARY=$(hud_binary) || exit 1
    MYNA_HUD_BINARY=$MYNA_HUD_BINARY ./myna-hud-host > out/host.log 2>&1 & host=$!
fi
D=com.canonical.Myna.Dictation
act() { gdbus call --session -d $D -o /com/canonical/Myna/Dictation -m $D.Act "$1" "$2" >/dev/null; }
step() { echo "{\"kind\":\"step\",\"text\":\"Ask AI\",\"since_ms\":$(( $(date +%s) * 1000 - 5000 )),\"show_after_s\":0,\"skippable\":true,\"hint\":\"Esc to skip\"}"; }
key() { timeout 5 sh -c "echo $1 > keys.fifo"; sleep 0.8; }
presses() { grep -c '^escape' out/daemon.log; }
holds() { gdbus call --session -d org.kde.kglobalaccel -o /kglobalaccel -m org.kde.KGlobalAccel.allComponents | grep -q myna_session_keys; }
released() { ! holds; }
sleep 3
if [ -f use-snap-hud ]; then
    expect "snap run hands the host's word to the confined HUD" test "$(MYNA_HUD_ESCAPE=host snap run --shell myna.hud -c 'echo $MYNA_HUD_ESCAPE')" = host
    expect "the HUD runs confined" bash -c 'for p in $(pgrep -x myna-hud); do grep -q "snap.myna.hud" /proc/$p/attr/current && exit 0; done; exit 1'
fi
key escape
expect "idle: Escape is not taken" test "$(presses)" = 0
expect "idle: no shortcut registered" released
act processing "$(step)"; sleep 2.5
shot 1-step
expect "step running: the shortcut is registered" holds
key escape
expect "step running: one press reaches the daemon" test "$(presses)" = 1
key escape@900
expect "a held key is one press" test "$(presses)" = 2
act idle ""; sleep 1.5
expect "step over: the shortcut is given back" released
key escape
expect "step over: Escape no longer reaches the daemon" test "$(presses)" = 2
act processing "$(step)"; sleep 1.5
key escape
expect "a second step holds it again" test "$(presses)" = 3
shot 2-second
pkill -9 -x myna-hud 2>/dev/null; sudo -n pkill -9 -x myna-hud; sleep 6
key escape
expect "a killed HUD's restart holds Escape again" test "$(presses)" = 4
act idle ""; sleep 1.5
expect "and gives it back after" released
act processing "$(step)"; sleep 1.5
kill $host; wait $host 2>/dev/null; sleep 1
pgrep -a -x myna-hud
python3 kglobalaccel-escape.py 5 > out/after.log 2>&1 &
after=$!
for _ in $(seq 50); do grep -q ready out/after.log && break; sleep 0.2; done
key escape
wait $after
echo "a fresh component asks for Escape after the host stopped:"; cat out/after.log
expect "host stopped: a new holder gets Escape and its press" grep -q "globalShortcutPressed" out/after.log
sudo pkill -f uinput-keys.py; pkill -f fake-daemon.py; pkill -9 -x "$APP"
tail -5 out/host.log
verdict
