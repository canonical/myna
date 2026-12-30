#!/bin/bash
# Print the full commit sha a ref names, from the current checkout: a full sha
# as is, an abbreviated sha, a tag, or a branch (origin/<branch>). Exits 1 when
# it names nothing or is ambiguous, so a job is refused before it provisions
# for hours and dies on `couldn't find remote ref`.
# Usage: resolve-ref.sh REF
set -euo pipefail
ref=${1:?usage: resolve-ref.sh REF}
if [[ $ref =~ ^[0-9a-f]{40}$ ]]; then
    echo "$ref"
    exit 0
fi
for candidate in "$ref" "origin/$ref"; do
    if sha=$(git rev-parse --verify -q "$candidate^{commit}" 2>/dev/null); then
        echo "$sha"
        exit 0
    fi
done
echo "resolve-ref: '$ref' names no commit (or is ambiguous) in origin" >&2
exit 1
