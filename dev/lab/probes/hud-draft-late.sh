#!/bin/bash
# Lab probe: a HUD that starts after the dictation began, with the draft
# already held, as on a starved CI runner where the snap takes seconds to
# start. Its first snapshot carries the state and the draft together, and
# the window must still come up tall enough for the bubble. Push
# myna-config:myna-hud-host, myna-hud, fake-daemon.py and desktop-lib.sh.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
fake_daemon || exit 1
call() { gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Draft "$@" >/dev/null; }
MYNA_HUD_BINARY=$(hud_binary) || exit 1
export MYNA_HUD_BINARY
call recording "The quick brown fox" ""
./myna-hud-host > out/host.log 2>&1 & host=$!
sleep 8
line=$(wins | grep -i hud)
echo "late start: $line" | tee out/late.txt
shot late
call idle "" ""
kill $host; wait $host 2>/dev/null
pkill -f fake-daemon.py
[ "$(echo "$line" | awk '{print $5}')" -gt 100 ]
