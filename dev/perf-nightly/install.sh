#!/usr/bin/env bash
# Install the nightly perf gate on chug: the script, a systemd user timer, and
# the first-run check. Run from a checkout, again after changing the script.
#
#     dev/perf-nightly/install.sh [HOST]        (default 192.168.1.101)
#
# Needs passwordless `sudo -n cpupower` there (the governor), linger on, and
# https access to github.com. Nothing is measured here: `ssh HOST
# 'systemctl --user start myna-perf-nightly.service'` runs it now, which
# waits for ~/perf-gate.lock like the timer does.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
HOST=${1:-192.168.1.101}

ssh "$HOST" 'sudo -n cpupower frequency-info -p >/dev/null && loginctl show-user "$USER" -p Linger | grep -q yes' \
  || { echo "install: $HOST needs sudo -n cpupower and linger" >&2; exit 1; }
ssh "$HOST" 'mkdir -p ~/myna-perf-nightly/bin ~/.config/systemd/user'
rsync -a "$HERE/perf-nightly.sh" "$HOST:myna-perf-nightly/bin/"
rsync -a "$HERE/myna-perf-nightly.service" "$HERE/myna-perf-nightly.timer" "$HOST:.config/systemd/user/"
ssh "$HOST" 'systemctl --user daemon-reload && systemctl --user enable --now myna-perf-nightly.timer && systemctl --user list-timers myna-perf-nightly.timer --no-pager'
