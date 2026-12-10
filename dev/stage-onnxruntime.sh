#!/bin/bash
# Stage ONNX Runtime into a snap project as onnxruntime/lib/libonnxruntime.so
# and onnxruntime/doc/: the library inside the onnxruntime wheel server/uv.lock
# pins, so a Rust snap runs on the same Microsoft build as the speech snaps
# and moves when they do.
#
#   dev/stage-onnxruntime.sh <snap-dir>
set -euo pipefail

snap_dir="$(cd "$1" && pwd)"
repo_root="$(cd "$(dirname "$0")/.." && pwd)"

read -r url pin < <(python3 - "$repo_root/server/uv.lock" <<'PY'
import platform, sys, tomllib
machine = platform.machine()
lock = tomllib.load(open(sys.argv[1], "rb"))
ort = next(p for p in lock["package"] if p["name"] == "onnxruntime")
wheel = next(w for w in ort["wheels"] if "-cp312-cp312-" in w["url"] and machine in w["url"])
print(wheel["url"], wheel["hash"].removeprefix("sha256:"))
PY
)
cache="${XDG_CACHE_HOME:-$HOME/.cache}/myna/wheels/$pin"
wheel="$cache/$(basename "$url")"
pinned() { [ "$(sha256sum "$wheel" 2>/dev/null | cut -d' ' -f1)" = "$pin" ]; }
if ! pinned; then
    mkdir -p "$cache"
    curl --fail --silent --show-error --location --retry 5 --output "$wheel.part" "$url"
    mv "$wheel.part" "$wheel"
    pinned || { echo "error: $wheel is not the sha256 uv.lock pins" >&2; exit 1; }
fi
rm -rf "$snap_dir/onnxruntime"
mkdir -p "$snap_dir/onnxruntime"
unzip -q -j -d "$snap_dir/onnxruntime/lib" "$wheel" 'onnxruntime/capi/libonnxruntime.so.*'
mv "$snap_dir"/onnxruntime/lib/libonnxruntime.so.* "$snap_dir/onnxruntime/lib/libonnxruntime.so"
unzip -q -j -d "$snap_dir/onnxruntime/doc" "$wheel" onnxruntime/LICENSE onnxruntime/ThirdPartyNotices.txt
echo "staged ONNX Runtime $(basename "$url" | cut -d- -f2) into $snap_dir"
