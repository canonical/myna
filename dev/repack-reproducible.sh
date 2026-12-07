#!/bin/bash
# Re-pack every .snap and .comp in a directory so identical contents give the
# same bytes (and so the same sha3-384, which the store dedupes components on).
#
#   dev/repack-reproducible.sh <dir>
#
# snapcraft packs inside its build container, which drops SOURCE_DATE_EPOCH,
# and mksquashfs then stamps the build time and every file's mtime into the
# image. `snap pack` run here with the variable set makes mksquashfs use that
# instant for both. Compression is kept; lzo makes this a minutes-long step
# even for the multi-GB model components.
set -euo pipefail

dir=$(cd "$1" && pwd)
export SOURCE_DATE_EPOCH=1
work=$(mktemp -d)
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT

shopt -s nullglob
for image in "$dir"/*.snap "$dir"/*.comp; do
    compression=$(unsquashfs -s "$image" | sed -n 's/^Compression //p')
    [[ ! -e $work/tree ]] || { chmod -R u+w "$work/tree"; rm -rf "$work/tree"; }
    unsquashfs -no-progress -no-xattrs -d "$work/tree" "$image" >/dev/null
    snap pack --compression="$compression" --filename="$work/out" "$work/tree" >/dev/null
    mv -f "$work/out" "$image"
    openssl dgst -sha3-384 -r "$image"
done
