#!/bin/bash
# Where the batch final latency goes on this machine, run as root from a
# checkout on the lab machine (dispatch it with the testflinger workflow's
# `suites` input). Not gated; everything it learns lands in out/:
#   probe.out    the tree's adapter under the snap's python: the detector
#                alone, and the final latency with the guard off, on, on with
#                other thread counts and with an instant detector;
#   latency.out  the bench's English batch and streaming rows through the
#                installed snap, with the region profiler on in the server;
#   zones.out    that run's per-zone table (.kb/profiling.md);
#   gpu-*        the same on the NVIDIA engine, with ORT's own trace of the
#                encoder (kernels and copies), where there is a GPU.
set -eux
HERE=$(cd "$(dirname "$0")" && pwd)
TREE=$(cd "$HERE/../.." && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
lab_setup
snap set system experimental.user-daemons=true

# What the profiler writes from the server, a snap service: its own common dir.
PROFILE=/var/snap/myna-parakeet/common/profile
dropin=/etc/systemd/system/snap.myna-parakeet.server.service.d
profile_on() {
    rm -rf "$PROFILE" && mkdir -p "$PROFILE" "$dropin"
    printf '[Service]\nEnvironment=MYNA_PROFILE_DIR=%s\nEnvironment=MYNA_PROFILE_NAME=server\n%s\n' \
        "$PROFILE" "${1:-}" > "$dropin/profile.conf"
    systemctl daemon-reload
}
collect() { # <name>
    mkdir -p "zones-$1"
    cp -r "$PROFILE"/. "zones-$1"/ 2>/dev/null || true
    python3 -I "$TREE/dev/profile_report.py" "zones-$1" > "zones-$1.out" 2>&1 || true
    cat "zones-$1.out"
}

# 1. The probe: the tree's server code over the snap's interpreter and models.
snap install --channel=latest/edge/main myna-parakeet+model-parakeet-int8
rev=$(snap list myna-parakeet | awk 'NR==2 {print $3}')
snap stop myna-parakeet.server || true
SNAP_DIR=/snap/myna-parakeet/current
PYTHONPATH="$TREE/server/src" "$SNAP_DIR/bin/python3" "$HERE/latency_probe.py" \
    --model "/snap/myna-parakeet/components/$rev/model-parakeet-int8" \
    --guard "$SNAP_DIR/usr/share/myna/language-detector" \
    --manifest "$HERE/out/fleurs-smoke/manifest.json" --clips 24 \
    --out probe.json 2>&1 | tee probe.out || true
# The tree's detector, which the published snap does not carry yet.
if ! { apt-get install -y -q python3-venv && python3 -m venv "$HERE/out/uv-venv" &&
    "$HERE/out/uv-venv/bin/pip" install -q uv &&
    "$HERE/out/uv-venv/bin/uv" run --script "$TREE/dev/language-detector/export_whisper_lid_onnx.py" \
        "$HERE/out/detector" > detector-export.out 2>&1; }; then
    echo "latency: tree detector export failed, see detector-export.out"
fi
PYTHONPATH="$TREE/server/src" "$SNAP_DIR/bin/python3" "$HERE/latency_probe.py" \
    --model "/snap/myna-parakeet/components/$rev/model-parakeet-int8" \
    --guard "$HERE/out/detector" \
    --manifest "$HERE/out/fleurs-smoke/manifest.json" --clips 24 \
    --out probe-tree-detector.json 2>&1 | tee probe-tree-detector.out || true
# The same, with the clips spoken in real time: the detector then runs while
# the user is still talking, not beside the final decode.
PYTHONPATH="$TREE/server/src" "$SNAP_DIR/bin/python3" "$HERE/latency_probe.py" \
    --model "/snap/myna-parakeet/components/$rev/model-parakeet-int8" \
    --guard "$HERE/out/detector" --paced \
    --manifest "$HERE/out/fleurs-smoke/manifest.json" --clips 10 \
    --out probe-paced.json 2>&1 | tee probe-paced.out || true
# Whisper tiny as the detector, to weigh its cost against its verdicts.
if MYNA_LID_REPO=openai/whisper-tiny MYNA_LID_REVISION=169d4a4341b33bc18d8881c4b69c2e104e1cc0af \
    "$HERE/out/uv-venv/bin/uv" run --script "$TREE/dev/language-detector/export_whisper_lid_onnx.py" \
    "$HERE/out/detector-tiny" > detector-tiny-export.out 2>&1; then
    PYTHONPATH="$TREE/server/src" "$SNAP_DIR/bin/python3" "$HERE/latency_probe.py" \
        --model "/snap/myna-parakeet/components/$rev/model-parakeet-int8" \
        --guard "$HERE/out/detector-tiny" \
        --manifest "$HERE/out/fleurs-smoke/manifest.json" --clips 24 \
        --out probe-tiny-detector.json 2>&1 | tee probe-tiny-detector.out || true
else
    echo "latency: tiny detector export failed, see detector-tiny-export.out"
fi
snap remove --purge myna-parakeet

# 2. The bench through the installed snap, the server profiling.
lab_bench
profile_on
export MYNA_PROFILE_DIR="$PROFILE" MYNA_PROFILE_NAME=server
$BENCH run --config "$HERE/latency.yaml" 2>&1 | tee latency.out || true
snap stop myna-parakeet.server || true
collect cpu
$BENCH summarize --in latency.jsonl --no-ci > latency-summary.out 2>&1 || true
cat latency-summary.out

# 3. The NVIDIA engine, where there is one.
if command -v nvidia-smi >/dev/null && nvidia-smi >/dev/null 2>&1; then
    snap remove --purge myna-parakeet || true
    profile_on 'Environment=MYNA_ORT_PROFILE=1'
    export MYNA_ORT_PROFILE=1
    $BENCH run --config "$HERE/gpu.yaml" 2>&1 | tee gpu-bench.out || true
    snap stop myna-parakeet.server || true
    nvidia-smi --query-gpu=name,driver_version,clocks.max.sm --format=csv > gpu-nvidia-smi.out 2>&1 || true
    collect gpu
    cp "$PROFILE"/ort-encoder*.json . 2>/dev/null || true
    python3 -I "$HERE/ort_trace_summary.py" "$PROFILE"/ort-encoder*.json > gpu-ort.out 2>&1 || true
    cat gpu-ort.out
    $BENCH summarize --in gpu.jsonl --no-ci > gpu-summary.out 2>&1 || true
    cat gpu-summary.out
fi

rm -rf "$dropin"
lab_denials
