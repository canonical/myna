#!/usr/bin/env bash
# The store's current parakeet and whisper with the components the images
# install, in snapd's cache layout (the file named by its sha3-384), for
# e2e.yml's `store-inputs` job to hand to the shards:
#
#   e2e-tests/ci-blobs.sh CHANNEL OUT_DIR
#
# Every shard of every set refreshes the same two snaps to CHANNEL, 1 GB from
# the store at 3 to 10 MB/s (up to 185 s a shard); with these in the VM's
# snapd cache (run-suite.sh's backend-cache) the refresh links them. A
# revision that moved on meanwhile misses the cache and downloads as before.
set -euo pipefail

channel=$1
out=$2
tmp=$(mktemp -d)
trap 'rm -r -- "$tmp"' EXIT
mkdir -p "$out"

for spec in myna-parakeet+model-parakeet-int8 myna-whisper+model-base; do
    for try in 1 2 3 4; do
        snap download "$spec" --channel="$channel" --target-directory="$tmp" >&2 && break
        [ "$try" -lt 4 ] || { echo "cannot download $spec from $channel" >&2; exit 1; }
        sleep 15
    done
done
for f in "$tmp"/*.snap "$tmp"/*.comp; do
    python3 -I - "$f" "$out" <<'PY'
import hashlib, os, shutil, sys
src, out = sys.argv[1:]
h = hashlib.sha3_384()
with open(src, "rb") as f:
    for chunk in iter(lambda: f.read(1 << 20), b""):
        h.update(chunk)
shutil.copyfile(src, os.path.join(out, h.hexdigest()))
PY
done
ls -l "$out" >&2
