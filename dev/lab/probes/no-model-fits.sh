#!/bin/bash
# Lab probe: use-engine where no model fits. The rig's VM has no GPU, so
# nvidia-gpu names an engine nothing here can run; each command is cut at 120 s
# and timed, because a hang or a prompt loop is the failure. Results in out/.
#
#   MYNA_LAB_HOST=chug dev/lab/check.sh --bin myna-config \
#     --probe dev/lab/probes/no-model-fits.sh --targets gnome:resolute --snapshot rig
cd ~/lab || exit 1
mkdir -p out
exec > out/no-model-fits.txt 2>&1
snap list myna-whisper myna-parakeet
for s in myna-whisper myna-parakeet; do
    sudo snap refresh "$s" --channel=latest/edge/main 2>&1 | tail -2
    sudo snap connect "$s:hardware-observe" 2>&1 || true
done
snap list myna-whisper myna-parakeet
run() {
    local name=$1 t0=$EPOCHSECONDS rc
    shift
    echo "=== $name: $*"
    sudo timeout -k 5 120 "${@:2}" </dev/null 2>&1 | tail -15
    rc=${PIPESTATUS[0]}
    echo "=== $name: exit $rc after $((EPOCHSECONDS - t0)) s"
}
for pair in myna-whisper:whisper myna-parakeet:parakeet; do
    snap=${pair%%:*} cmd=$snap.${pair##*:}
    echo "##### $snap"
    echo "--- before"
    sudo "$cmd" status --format=json | jq -c '{engine, model, notices}' 2>&1
    run "$snap use-engine nvidia-gpu" sudo "$cmd" use-engine nvidia-gpu --assume-yes
    sudo "$cmd" status --format=json | jq -c '{engine, model, notices}' 2>&1
    run "$snap use-engine nvidia-gpu, no --assume-yes, no tty" sudo "$cmd" use-engine nvidia-gpu
    run "$snap use-engine --auto" sudo "$cmd" use-engine --auto --assume-yes
    sudo "$cmd" status --format=json | jq -c '{engine, model, notices}' 2>&1
    run "$snap use-engine --auto, no --assume-yes, no tty" sudo "$cmd" use-engine --auto
    echo "--- the service"
    snap services "$snap"
    sudo journalctl -u "snap.$snap.server.service" --no-pager -n 6 | cut -c1-220
    run "$snap use-engine cpu" sudo "$cmd" use-engine cpu --assume-yes
    sudo "$cmd" status --format=json | jq -c '{engine, model, notices}' 2>&1
done
