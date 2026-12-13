#!/bin/bash
# check.sh SNAP COMPONENT: install the diarization snap, then its model
# component a second later (the order snapd gets from a Settings install),
# and require the service to come up on its own. Needs root and snapd.
set -euo pipefail
snap_file=$1
comp_file=$2

journal() { journalctl -u snap.myna-diarization.server.service --no-pager -o cat "$@"; }

snap remove --purge myna-diarization >/dev/null 2>&1 || true
start=$(date '+%Y-%m-%d %H:%M:%S')
snap install --dangerous "$snap_file"
sleep 1
snap install --dangerous "$comp_file"

sock=/var/snap/myna-diarization/common/share/provider/diarization.sock
for _ in $(seq 1 60); do
    if systemctl is-active --quiet snap.myna-diarization.server.service && [ -S "$sock" ]; then
        echo "PASS: serving without a restart: $sock"
        exit 0
    fi
    sleep 1
done
echo "FAIL: not serving 60 s after the component was installed"
systemctl status snap.myna-diarization.server.service --no-pager || true
journal --since "$start" | tail -20 || true
exit 1
