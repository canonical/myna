#!/usr/bin/env bash
# Put the store's current parakeet and whisper, with the components the e2e
# images install, in the lab's backend cache, as CI's store-inputs job does
# (e2e-tests/ci-blobs.sh). run-suite.sh reads it with E2E_BACKEND_CACHE and
# links what a refresh to the channel needs, instead of downloading it in the
# VM, where one component ran at 1.5 % in two minutes; the host fetches it in
# minutes. Blobs older than three days are dropped, as run-suite.sh does.
# Usage: seed-cache.sh [CHANNEL]    (default latest/edge/main)
# Environment: MYNA_LAB_ROOT (default ~/myna-lab).
set -euo pipefail
ROOT=$(realpath "${MYNA_LAB_ROOT:-$HOME/myna-lab}")
channel=${1:-latest/edge/main}
HERE=$(cd "$(dirname "$0")" && pwd)
export TMPDIR=$ROOT/tmp
new=$(mktemp -d "$ROOT/tmp/seed.XXXXXX")
trap 'rm -rf -- "$new"' EXIT
mkdir -p "$ROOT/backend-cache"
find "$ROOT/backend-cache" -type f -mtime +3 -delete
"$HERE/../../e2e-tests/ci-blobs.sh" "$channel" "$new" >/dev/null
added=0
for f in "$new"/*; do
    [ -e "$ROOT/backend-cache/${f##*/}" ] && continue
    mv -- "$f" "$ROOT/backend-cache/"
    added=$((added + 1))
done
echo "seeded $added new blobs from $channel into $ROOT/backend-cache"
