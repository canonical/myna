#!/bin/sh
# Sign the myna-config source package of HEAD for each series named and dput
# it to the edge PPA. CI runs it on a push to main (.github/workflows/deb.yml).
#
#   upload-edge.sh <series>...
#
# EDGE_PPA_KEY_ID  fingerprint of the secret key in the keyring, required
# EDGE_PPA_ATTEMPT the ~edgeN counter, default 1; bump it to re-upload a
#                  commit Launchpad already has (CI passes the run attempt)
# EDGE_PPA_TARGET  dput target, default ppa:charles05/myna-edge
# DPUT_FLAGS       extra dput flags, e.g. --simulate
# EDGE_UPLOADED    a file that gets a "SERIES VERSION" line for each upload
#                  dput accepted, for edge_ppa.py wait: dput says "Successfully
#                  uploaded" even when Launchpad then rejects the upload
set -eu

here=$(cd "$(dirname "$0")" && pwd)
: "${EDGE_PPA_KEY_ID:?the fingerprint of the signing key}"
target=${EDGE_PPA_TARGET:-ppa:charles05/myna-edge}
[ $# -gt 0 ] || { echo "usage: $0 <series>..." >&2; exit 2; }

# The series share one orig tarball: only the first upload carries it, a
# second copy of the same file is refused by the PPA (ftp 550).
orig=-sa
for series in "$@"; do
    stage=$(PPA=${EDGE_PPA_ATTEMPT:-1} PPA_TAG=edge SERIES=$series "$here/build-source.sh")
    # -d: the host lacks the series' build dependencies, Launchpad checks them.
    (cd "$stage" && dpkg-buildpackage -S "$orig" -d -us -uc)
    orig=-sd
    changes=$(ls "$stage"/../myna-config_*_source.changes)
    debsign -k"$EDGE_PPA_KEY_ID" "$changes"
    # Launchpad's ftp answers a second upload right after the first with
    # "550 internal server error": wait between series, retry with backoff.
    for wait in 30 60 120 240; do
        sleep "$wait"
        # shellcheck disable=SC2086
        dput ${DPUT_FLAGS:-} "$target" "$changes" && break
        rm -f "${changes%.changes}.ppa.upload"
        [ "$wait" = 240 ] && exit 1
    done
    [ -z "${EDGE_UPLOADED:-}" ] || echo "$series $(sed -n 's/^Version: //p' "$changes")" >> "$EDGE_UPLOADED"
done
