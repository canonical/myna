#!/bin/sh
# Sign the myna-config source package of HEAD for each series named and dput
# it to the edge PPA. CI runs it on a push to main (.github/workflows/deb.yml).
#
#   upload-edge.sh <series>...
#
# EDGE_PPA_KEY_ID  fingerprint of the secret key in the keyring, required
# EDGE_PPA_ATTEMPT the ~edgeN counter, default 1; bump it to re-upload a
#                  commit Launchpad already has (CI passes the run attempt)
# EDGE_PPA_TARGET  dput target, default ppa:canonical-desktop-team/myna-edge
# DPUT_FLAGS       extra dput flags, e.g. --simulate
set -eu

here=$(cd "$(dirname "$0")" && pwd)
: "${EDGE_PPA_KEY_ID:?the fingerprint of the signing key}"
target=${EDGE_PPA_TARGET:-ppa:canonical-desktop-team/myna-edge}
[ $# -gt 0 ] || { echo "usage: $0 <series>..." >&2; exit 2; }

for series in "$@"; do
    stage=$(PPA=${EDGE_PPA_ATTEMPT:-1} PPA_TAG=edge SERIES=$series "$here/build-source.sh")
    # -d: the host lacks the series' build dependencies, Launchpad checks them.
    (cd "$stage" && dpkg-buildpackage -S -sa -d -us -uc)
    changes=$(ls "$stage"/../myna-config_*_source.changes)
    debsign -k"$EDGE_PPA_KEY_ID" "$changes"
    # shellcheck disable=SC2086
    dput ${DPUT_FLAGS:-} "$target" "$changes"
done
