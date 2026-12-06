#!/bin/bash
# Fetch the disfluency tagger component the store publishes, as
# <out>/myna-text+model-disfluency-en.comp, checked against its pinned hash.
#
#   dev/fetch-tagger.sh <out dir>
#
# The tagger has no public home, so CI cannot stage it from source: it takes
# the store's revision (6), the bytes every myna-text revision ships, and
# packs the snap beside an empty component.
set -euo pipefail

out=$1
sha3=95380ec35aa2a2b8e6d36323eea29b2ef851f11864af4b5cd604a112efc1f3d723ad10737bc91c50188207140202960c
mkdir -p "$out"
comp="$out/myna-text+model-disfluency-en.comp"
sha3_of() { python3 -I -c 'import hashlib, sys; print(hashlib.sha3_384(open(sys.argv[1], "rb").read()).hexdigest())' "$1" 2>/dev/null; }
if [ "$(sha3_of "$comp")" != "$sha3" ]; then
    curl --fail --silent --show-error --location --retry 5 -o "$comp" \
        https://api.snapcraft.io/api/v1/snaps/resources/download/snap_mzPec2ZfqbJiZsxtVtqO9bzmQ4pcMRVp.model-disfluency-en_6
fi
got=$(sha3_of "$comp")
[ "$got" = "$sha3" ] || { echo "fetch-tagger: $comp is $got, not $sha3" >&2; exit 1; }
