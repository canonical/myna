#!/bin/bash
# Fetch the disfluency tagger component the store publishes, as
# <out>/myna-text+model-disfluency-en.comp, checked against its pinned hash.
#
#   dev/fetch-tagger.sh <out dir>
#
# The tagger has no public home, so CI cannot stage it from source: it takes
# the store's revision (86, v1), the bytes every myna-text revision ships, and
# packs the snap beside an empty component.
set -euo pipefail

out=$1
sha3=5729140bde1535ecc42446291e73292500a93927c4791688a40a2f92b1fe7bebd6017caedd0c160bb71899879a169779
mkdir -p "$out"
comp="$out/myna-text+model-disfluency-en.comp"
sha3_of() { python3 -I -c 'import hashlib, sys; print(hashlib.sha3_384(open(sys.argv[1], "rb").read()).hexdigest())' "$1" 2>/dev/null; }
if [ "$(sha3_of "$comp")" != "$sha3" ]; then
    curl --fail --silent --show-error --location --retry 5 -o "$comp" \
        https://api.snapcraft.io/api/v1/snaps/resources/download/snap_mzPec2ZfqbJiZsxtVtqO9bzmQ4pcMRVp.model-disfluency-en_86
fi
got=$(sha3_of "$comp")
[ "$got" = "$sha3" ] || { echo "fetch-tagger: $comp is $got, not $sha3" >&2; exit 1; }
