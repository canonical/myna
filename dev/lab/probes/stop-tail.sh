#!/bin/bash
# Lab probe: the capture tail after the stop press, through the tree's own
# daemon. A fake backend (server/ from the tree, --record-pcm) keeps every
# sample it is sent; a virtual microphone plays a clip whose tone steps up
# every 50 ms, so the last sample says where in the clip capture ended. The
# stop cue is routed into the same microphone, so it would show in the tail.
# Three runs: the tail with the tone still playing at the press (capture
# runs on to the cap), a control with MYNA_STOP_TAIL_MS=0, and the tail
# with the tone over 1.5 s before the press (the input is quiet, so the
# release ends capture at once).
# Push, with --snapshot rig: myna-desktop dev-up.sh the schemas srv.tgz
# (server/src of the tree) desktop-lib.sh field-app.py (the text field the
# daemon injects into). dev/lab/probes/stop-tail-check.py
# judges what comes back in out/.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
D=com.canonical.Myna.Dictation
P=/com/canonical/Myna/Dictation
state() { gdbus call --session -d $D -o $P -m org.freedesktop.DBus.Properties.Get $D State 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
toggle() { gdbus call --session -d $D -o $P -m $D.Toggle >/dev/null; }
wait_state() { for _ in $(seq 100); do [ "$(state)" = "$1" ] && return 0; sleep 0.2; done; return 1; }
node() { pw-dump | jq -er --arg n "$1" '.[] | select(.info.props["node.name"] == $n) | .id'; }

python3 -c 'import numpy, websockets' 2>/dev/null ||
    sudo apt-get install -y -qq python3-numpy python3-websockets >/dev/null 2>&1
mkdir -p out tree/dev tree/client/data/glib-2.0/schemas tree/target/debug
tar xzf srv.tgz -C tree
mv dev-up.sh tree/dev/ && mv ./*.gschema.xml tree/client/data/glib-2.0/schemas/
# Pushed beside it on noble, whose websockets 10.4 the server needs this for: dev/compat/sitecustomize.py.
mkdir -p tree/dev/compat && { mv sitecustomize.py tree/dev/compat/ 2>/dev/null || true; }
cp myna-desktop tree/target/debug/ && chmod +x tree/dev/dev-up.sh tree/target/debug/myna-desktop

fq=(); if [ "$LAB_DESKTOP" = kde ]; then
    timeout 60 ibus start --type kde-wayland >/dev/null 2>&1; sleep 2; fq=(--qt)
fi
GTK_THEME=Adwaita python3 field-app.py "${fq[@]}" out/field.json > out/field.log 2>&1 &
for _ in $(seq 50); do test -s out/field.json && break; sleep 0.2; done
focus_field() { gdbus call --session -d com.canonical.Myna.E2eField -o /com/canonical/Myna/E2eField -m org.freedesktop.Application.ActivateAction focus '[<"plain">]' '{}' >/dev/null; }
focus_field; sleep 2

systemd-run --user --quiet --collect --unit=labmic pw-loopback -m '[ FL ]' \
    --capture-props='media.class=Audio/Sink node.name=lab_mic_in node.description=LabMicIn' \
    --playback-props='media.class=Audio/Source node.name=lab_mic node.description=LabMic'
for _ in $(seq 50); do node lab_mic >/dev/null 2>&1 && node lab_mic_in >/dev/null 2>&1 && break; sleep 0.2; done
wpctl set-default "$(node lab_mic)"
wpctl set-default "$(node lab_mic_in)"

python3 - <<'PY'
import math, struct, wave
rate, seg = 16000, 800
for name, tone in (("clip.wav", 240), ("quiet.wav", 30)):
    with wave.open(name, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate)
        for k in range(240):
            f = 500 + 25 * k
            w.writeframes(b"".join(struct.pack("<h", int(9000 * math.sin(2 * math.pi * f * i / rate)) if k < tone else 0) for i in range(seg)))
PY

run() { # NAME TAIL_MS CLIP
    local name=$1 tail=$2 clip=$3 t_on
    systemctl --user set-environment MYNA_STOP_TAIL_MS="$tail"
    rm -rf "out/pcm-$name"
    MYNA_DEV_TARGET=$PWD/tree/target tree/dev/dev-up.sh up --no-build --no-config --backend fake \
        -- --record-pcm "$PWD/out/pcm-$name" --transcript hello > "out/dev-up-$name.log" 2>&1 || { cat "out/dev-up-$name.log"; return 1; }
    wait_state idle || { echo "no idle daemon"; return 1; }
    focus_field; sleep 1
    t_on=$(date +%s.%N)
    toggle; wait_state recording || {
        echo "not recording, state $(state)"
        journalctl --user -u myna-dev-daemon -u myna-dev-backend --no-pager -o cat | tail -30 > "out/daemon-$name.log"
        return 1
    }
    sleep 1
    local t_play t_press t_rec
    t_rec=$(date +%s.%N)
    pw-record --target lab_mic --rate 16000 --channels 1 "out/mic-$name.wav" > /dev/null 2>&1 &
    sleep 0.5
    t_play=$(date +%s.%N)
    pw-play --target lab_mic_in "$clip" > "out/play-$name.log" 2>&1 &
    sleep 3
    t_press=$(date +%s.%N)
    toggle
    wait_state idle
    sleep 1
    echo "$name $tail $t_play $t_press $t_rec $t_on" >> out/times.txt
    tree/dev/dev-up.sh down >> "out/dev-up-$name.log" 2>&1
    pkill -x pw-play; pkill -x pw-record
}
: > out/times.txt
run control 0 clip.wav || exit 1
run tail 250 clip.wav || exit 1
run quiet 250 quiet.wav || exit 1
systemctl --user unset-environment MYNA_STOP_TAIL_MS
ls -la out/pcm-*/ > out/pcm-list.txt
echo "stop-tail probe finished"
