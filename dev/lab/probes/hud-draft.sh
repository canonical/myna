#!/bin/bash
# Lab probe: the HUD's draft bubble beside the pill, as myna-hud-host starts
# it on Plasma and Xfce, with short, medium and very long text. Push
# myna-config:myna-hud-host, myna-hud, fake-daemon.py and desktop-lib.sh (and
# on Plasma libgtk4-layer-shell.so.0 when the image lacks it).
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
fake_daemon || exit 1
draft() { gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Draft "$1" "$2" "$3" >/dev/null; sleep 2; }
MYNA_HUD_BINARY=$(hud_binary) || exit 1
export MYNA_HUD_BINARY
./myna-hud-host > out/host.log 2>&1 & host=$!
sleep 3
draft recording "" ""; shot 0-pill
draft recording "Short words" " here"; shot 1-short
medium=$(printf 'the quick brown fox jumps over the lazy dog %.0s' 1 2 3 4)
draft recording "$medium" " and more"; shot 2-medium
long=$(printf 'the quick brown fox jumps over the lazy dog %.0s' $(seq 20))
draft recording "$long" " the very end"; shot 3-long
wins | grep -i hud
draft idle "" ""
kill $host; wait $host 2>/dev/null
pkill -f fake-daemon.py
