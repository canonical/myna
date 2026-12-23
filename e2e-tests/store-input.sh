#!/usr/bin/env bash
# The store's build of one backend, for a suite that sideloads it when the
# branch built none (its inputs are main's): the snap and the components the
# suites install, from CHANNEL, as the VARs run-suite.sh reads.
#
#   e2e-tests/store-input.sh NAME CHANNEL OUT_DIR
#
# Prints E2E_<NAME>_SNAP=PATH and E2E_<NAME>_COMP="PATH..." on stdout. A
# download that goes quiet is cut at SNAP_TIMEOUT (240 s) and tried again.
set -euo pipefail

name=$1 channel=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out"
out=$(cd "$out" && pwd)
spec=myna-$name
for c in $("$here/ci-components.sh" "$name"); do spec=$spec+$c; done

for try in 1 2 3 4; do
    rm -rf "${out:?}/$name"
    mkdir -p "$out/$name"
    "${SNAP_BIN:-snap}" download "$spec" --channel="$channel" --target-directory="$out/$name" >&2 \
        && break
    [ "$try" -lt 4 ] || { echo "cannot download $spec from $channel" >&2; exit 1; }
    sleep "${SNAP_RETRY_S:-15}"
done

snap=$(find "$out/$name" -name "myna-${name}_*.snap")
comps=$(find "$out/$name" -name "myna-${name}+*.comp" | sort | tr '\n' ' ')
upper=${name^^}
echo "E2E_${upper}_SNAP=$snap"
echo "E2E_${upper}_COMP=${comps% }"
