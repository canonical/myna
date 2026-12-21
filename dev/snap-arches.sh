#!/bin/sh
# Print the architectures snaps.yml builds <snap> for: the matrix's arch
# list minus the pairs its exclude block names.
#
#   dev/snap-arches.sh <snap> [workflow]
set -eu
snap=$1
workflow=${2:-$(cd "$(dirname "$0")/.." && pwd)/.github/workflows/snaps.yml}
awk -v snap="$snap" '
    /^ *arch: \[/ { gsub(/.*\[|\].*|,/, " "); n = split($0, all, " ") ; next }
    /^ *exclude:/ { inex = 1; next }
    inex && /^ *include:/ { inex = 0 }
    inex && /^ *- snap:/ { cur = $3; next }
    inex && /^ *arch:/ && cur == snap { skip[$2] = 1 }
    inex && /^ *- arch:/ { cur = "" }
    END { for (i = 1; i <= n; i++) if (!skip[all[i]]) print all[i] }
' "$workflow"
