#!/bin/bash
# Lab probe: `use-engine nvidia-gpu --assume-yes` on a machine with no GPU,
# left to run: what it installs, how long it takes, the state it leaves.
cd ~/lab || exit 1
mkdir -p out
exec > out/long.txt 2>&1
sudo snap refresh myna-whisper --channel=latest/edge/main 2>&1 | tail -1
sudo snap connect myna-whisper:hardware-observe 2>&1 || true
t0=$EPOCHSECONDS
# shellcheck disable=SC2024
sudo nohup myna-whisper.whisper use-engine nvidia-gpu --assume-yes </dev/null > out/use-engine.txt 2>&1 &
for _ in $(seq 40); do
    sleep 15
    echo "--- $((EPOCHSECONDS - t0)) s: $(pgrep -f "whisper use-engine" >/dev/null && echo running || echo finished)"
    snap changes 2>&1 | tail -3
    snap tasks "$(snap changes 2>/dev/null | awk 'END{print $1}')" 2>&1 | tail -4
    pgrep -f 'whisper use-engine' >/dev/null || break
done
cat out/use-engine.txt
sudo myna-whisper.whisper status --format=json | jq -c '{engine, model, notices}'
snap services myna-whisper
sudo journalctl -u snap.myna-whisper.server.service --no-pager -n 8 | cut -c1-220
