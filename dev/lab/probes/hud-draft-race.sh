#!/bin/bash
# Lab probe: the HUD grows a bubble when the draft follows the recording
# state at once, while the window is still mapping, as the daemon's does, on
# each GTK renderer. Push myna-config:myna-hud-host, myna-hud, fake-daemon.py
# and desktop-lib.sh. Fails when a bubble leaves the window pill-sized.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
fake_daemon || exit 1
call() { gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Draft "$@" >/dev/null; }
MYNA_HUD_BINARY=$(hud_binary) || exit 1
export MYNA_HUD_BINARY
rc=0
for renderer in ${LAB_RENDERERS:-ngl}; do
    LAB_RENDERER=$renderer ./myna-hud-host > "out/host-$renderer.log" 2>&1 & host=$!
    sleep 3
    for gap in 0 0.2 0.5; do
        call idle "" ""
        sleep 2
        call recording "" ""
        sleep "$gap"
        call recording "The quick brown fox" ""
        sleep 3
        line=$(wins | grep -i hud)
        echo "$renderer gap $gap: $line" | tee -a out/race.txt
        shot "$renderer-$gap"
        height=$(echo "$line" | awk '{print $5}')
        [ "${height:-0}" -gt 100 ] || rc=1
    done
    # The recogniser's guess alone, before anything is settled.
    call idle "" ""
    sleep 2
    call recording "" ""
    sleep 0.2
    call recording "" "The quick brown fox"
    sleep 3
    line=$(wins | grep -i hud)
    echo "$renderer guess only: $line" | tee -a out/race.txt
    shot "$renderer-guess"
    height=$(echo "$line" | awk '{print $5}')
    [ "${height:-0}" -gt 100 ] || rc=1
    call idle "" ""
    kill $host; wait $host 2>/dev/null
    sleep 2
done
pkill -f fake-daemon.py
exit $rc
