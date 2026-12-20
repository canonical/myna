#!/usr/bin/env bash
# shellcheck disable=SC2029  # the lab paths expand here on purpose
# Make a machine with LXD and provisioned e2e VMs a lab host for check.sh:
# its directory, and the nightly VM refresh (systemd user timer). Run again
# after changing anything in dev/lab/.
# Usage: MYNA_LAB_HOST=HOST dev/lab/setup-host.sh [FAKE_BACKEND_SNAP]
set -euo pipefail
HOST=${MYNA_LAB_HOST:?set MYNA_LAB_HOST to the lab machine (ssh destination)}
HERE=$(cd "$(dirname "$0")" && pwd)
ssh "$HOST" 'mkdir -p ~/myna-lab/bin ~/myna-lab/fake ~/myna-lab/tmp ~/.config/systemd/user && loginctl enable-linger'
rsync -a "$HERE/refresh.sh" "$HOST:myna-lab/bin/"
rsync -a "$HERE/myna-lab-refresh.service" "$HERE/myna-lab-refresh.timer" "$HOST:.config/systemd/user/"
[ -z "${1:-}" ] || rsync -a "$1" "$HOST:myna-lab/fake/"
ssh "$HOST" 'systemctl --user daemon-reload && systemctl --user enable --now myna-lab-refresh.timer && systemctl --user list-timers myna-lab-refresh.timer --no-pager'
