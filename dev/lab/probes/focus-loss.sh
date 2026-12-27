#!/bin/bash
# Lab probe: what a window taking the focus does to a dictation into a field.
# A dictation records into the field app; a second window with no text field
# is opened, then Alt+Tab is pressed. After each step: which window the field
# app thinks is active, the daemon's State, and the IBus focus events the
# daemon's engine logged. One trace per desktop in out/trace.txt.
# Push, with --snapshot rig: myna-desktop dev-up.sh the schemas srv.tgz
# desktop-lib.sh dictation-lib.sh field-app.py uinput-keys.py
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
mkdir -p out tree/dev tree/client/data/glib-2.0/schemas tree/target/debug "$HOME/myna-shot/out"
tar xzf srv.tgz -C tree
mv dev-up.sh tree/dev/ && mv ./*.gschema.xml tree/client/data/glib-2.0/schemas/
# Pushed beside it on noble, whose websockets 10.4 the server needs this for: dev/compat/sitecustomize.py.
mkdir -p tree/dev/compat && { mv sitecustomize.py tree/dev/compat/ 2>/dev/null || true; }
cp myna-desktop tree/target/debug/ && chmod +x tree/dev/dev-up.sh tree/target/debug/myna-desktop
cp dictation-lib.sh field-app.py uinput-keys.py "$HOME/myna-shot/" && chmod +x "$HOME/myna-shot/field-app.py"
echo myna-dev-daemon.service > "$HOME/myna-shot/unit"
python3 -c 'import numpy, websockets' 2>/dev/null ||
    sudo apt-get install -y -qq python3-numpy python3-websockets >/dev/null 2>&1
# shellcheck source=e2e-tests/tools/dictation-lib.sh
source "$HOME/myna-shot/dictation-lib.sh"
if [ "$LAB_DESKTOP" = kde ]; then timeout 60 ibus start --type kde-wayland >/dev/null 2>&1; sleep 2; fi
field_start || { echo "no field app"; exit 1; }

systemd-run --user --quiet --collect --unit=labmic pw-loopback -m '[ FL ]' \
    --capture-props='media.class=Audio/Sink node.name=lab_mic_in node.description=LabMicIn' \
    --playback-props='media.class=Audio/Source node.name=lab_mic node.description=LabMic'
node() { pw-dump | jq -er --arg n "$1" '.[] | select(.info.props["node.name"] == $n) | .id'; }
for _ in $(seq 50); do node lab_mic >/dev/null 2>&1 && node lab_mic_in >/dev/null 2>&1 && break; sleep 0.2; done
wpctl set-default "$(node lab_mic)"
wpctl set-default "$(node lab_mic_in)"
python3 - <<'PY'
import math, struct, wave
rate = 16000
with wave.open("tone.wav", "wb") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate)
    for k in range(600):
        w.writeframes(b"".join(struct.pack("<h", int(9000 * math.sin(2 * math.pi * (300 + 40 * (k % 10)) * i / rate))) for i in range(rate // 2)))
PY
pw-play --target lab_mic_in tone.wav > out/play.log 2>&1 &
PLAY=$!
trap 'kill "$PLAY" "${OTHER:-}" 2>/dev/null' EXIT

systemctl --user set-environment MYNA_DEBUG=1
MYNA_DEV_TARGET=$PWD/tree/target tree/dev/dev-up.sh up --no-build --no-config --backend fake \
    > out/dev-up.log 2>&1 || { cat out/dev-up.log; exit 1; }
wait_until 30 dictation_state_is idle || { echo "no idle daemon"; exit 1; }
keys_start || echo "no virtual keyboard" >> out/trace.txt
field_focus other; field_focus plain

cat > other-window.py <<'PY'
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk
app = Gtk.Application(application_id="com.canonical.Myna.E2eOther")
def activate(a):
    w = Gtk.ApplicationWindow(application=a, title="Myna e2e other window")
    w.set_default_size(300, 120)
    w.set_child(Gtk.Label(label="no text field here"))
    w.present()
app.connect("activate", activate)
app.run([])
PY

: > out/trace.txt
snap_state() { # label
    {
        echo "== $1: State=$(dictation_prop State) field.active=$(field_get active) field.focus=$(field_get focus)"
        journalctl --user -u "$MYNA_UNIT" --no-pager --since "@$(cat "$JOURNAL_MARK")" -o cat 2>/dev/null \
            | grep -E "IBus Focus|ctrl: (press|release|FocusOut|TargetGone)|focus" | tail -8
    } >> out/trace.txt
}
journal_mark
dictation_toggle
wait_until 10 dictation_state_is recording || { echo "never recording" >> out/trace.txt; exit 1; }
sleep 1; snap_state "recording, field focused"
session_env
GTK_THEME=Adwaita setsid python3 other-window.py > out/other.log 2>&1 < /dev/null &
OTHER=$!
sleep 4; snap_state "after the second window opened (no input given)"
key alt+Tab; sleep 3; snap_state "after Alt+Tab"
key alt+Tab; sleep 3; snap_state "after Alt+Tab again"
dictation_state_is recording && dictation_toggle
wait_until 15 dictation_state_is idle
snap_state "stopped"
cat out/trace.txt
