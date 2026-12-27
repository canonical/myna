#!/bin/bash
# Lab probe: the pill on a cold press, through the tree's own daemon and HUD
# and the rig's installed Parakeet. The speech backend is restarted so its
# model is cold, the first press is made, a sentence is played into the
# virtual microphone at once, and the screen is shot 1.5 s into the load.
# out/pill.txt has the daemon's State, AudioRms and StatusMessage every
# 250 ms; the HUD should say Listening with the level moving, untinted.
# Push, with --snapshot rig: myna-desktop myna-hud myna-config:myna-hud-host dev-up.sh the schemas
# desktop-lib.sh field-app.py en-sentence.wav.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
D=com.canonical.Myna.Dictation
P=/com/canonical/Myna/Dictation
prop() { gdbus call --session -d $D -o $P -m org.freedesktop.DBus.Properties.Get $D "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
toggle() { gdbus call --session -d $D -o $P -m $D.Toggle >/dev/null; }

mkdir -p out tree/dev tree/client/data/glib-2.0/schemas tree/target/debug
mv dev-up.sh tree/dev/ && mv ./*.gschema.xml tree/client/data/glib-2.0/schemas/
cp myna-desktop tree/target/debug/ && chmod +x tree/dev/dev-up.sh tree/target/debug/myna-desktop

fq=(); if [ "$LAB_DESKTOP" = kde ]; then
    timeout 60 ibus start --type kde-wayland >/dev/null 2>&1; sleep 2; fq=(--qt)
fi
GTK_THEME=Adwaita python3 field-app.py "${fq[@]}" out/field.json > out/field.log 2>&1 &
for _ in $(seq 50); do test -s out/field.json && break; sleep 0.2; done
focus_field() { gdbus call --session -d com.canonical.Myna.E2eField -o /com/canonical/Myna/E2eField -m org.freedesktop.Application.ActivateAction focus '[<"plain">]' '{}' >/dev/null; }

# The rig's virtual microphone, as the e2e suites use it.
mic=$(pw-dump | jq -er '.[] | select(.info.props["node.name"] == "myna-e2e-mic") | .id') && wpctl set-default "$mic"

MYNA_HUD_BINARY=$(hud_binary) || exit 1
systemctl --user set-environment MYNA_HUD_BINARY="$MYNA_HUD_BINARY"
MYNA_DEV_TARGET=$PWD/tree/target tree/dev/dev-up.sh up --no-build --no-config > out/dev-up.log 2>&1 || { cat out/dev-up.log; exit 1; }
for _ in $(seq 100); do [ "$(prop State)" = idle ] && break; sleep 0.2; done
# Xfce and KDE draw the pill with the HUD host, which the daemon does not spawn.
./myna-hud-host > out/host.log 2>&1 &
host=$!
sleep 4
[ "$(prop State)" = idle ] || { echo "no idle daemon"; exit 1; }
# Cold: the model unloads when the backend restarts, and loads on the first press.
for u in $(systemctl list-units --no-legend 'snap.myna-*.server.service' | awk '{print $1}'); do
    sudo -n systemctl restart "$u"
done
sleep 4
focus_field; sleep 2

t0=$(date +%s.%N)
toggle
timeout 60 pw-cat --playback --target myna-e2e-speaker en-sentence.wav &
clip=$!
shot_done=0
: > out/pill.txt
while kill -0 $clip 2>/dev/null; do
    t=$(python3 -c "print(round($(date +%s.%N) - $t0, 2))")
    echo "$t $(prop State) $(prop AudioRms) $(prop StatusMessage)" >> out/pill.txt
    if [ $shot_done = 0 ] && python3 -c "import sys; sys.exit(0 if $t >= 1.5 else 1)"; then shot cold-1p5; wins > out/wins.txt; shot_done=1; fi
    sleep 0.25
done
wait $clip
toggle
sleep 2
journalctl --user -u myna-dev-daemon --no-pager -o cat | grep -i "hud\|RegisterClient\|client" | tail -15 > out/daemon-hud.txt
kill $host
cat out/pill.txt
