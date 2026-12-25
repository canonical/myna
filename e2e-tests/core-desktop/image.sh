#!/bin/bash
# Build the stock Ubuntu Core Desktop GNOME image the lane boots, from the
# pinned inputs (../core-desktop-components.json), with a lab account:
# user lab/lab, autologin, passwordless sudo, SSH by the key in OUT/key.
# Myna is not in the image: the lane installs the snaps under test after
# boot, so one image serves every Myna commit and is cached per pin.
#
#   image.sh OUT [UCD_CHECKOUT]
#
# Needs ubuntu-image (classic snap), squashfs-tools, dosfstools, mtools,
# fakeroot, crudini, zstd, and sudo. Writes OUT/pc.img, OUT/key{,.pub},
# OUT/seed.manifest (the revisions it seeded; the lock pins the store
# ones, see `core-desktop-components.py lock --seed-manifest`).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
lock=$here/../core-desktop-components.json
out=$(mkdir -p "$1" && cd "$1" && pwd)
ucd=${2:-$out/ubuntu-core-desktop}
commit=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["canonical/ubuntu-core-desktop"])' "$lock")

[ -d "$ucd/.git" ] || git init -q "$ucd"
git -C "$ucd" fetch -q --depth 1 https://github.com/canonical/ubuntu-core-desktop "$commit"
git -C "$ucd" -c advice.detachedHead=false checkout -q --force FETCH_HEAD

python3 -I "$here/../tools/core-desktop-components.py" fetch "$ucd/snaps"

[ -e "$out/key" ] || ssh-keygen -q -t ed25519 -N '' -C myna-core-desktop -f "$out/key"

s=$ucd/snaps
revisions=()
while read -r pin; do revisions+=(--revision "$pin"); done \
    < <(python3 -I "$here/../tools/core-desktop-components.py" revisions)
(cd "$ucd" && umask 022 && ./build.sh \
    --no-build-snaps --no-pkgproxy \
    --desktop gnome \
    --model-account-key ci/account-key.assert \
    --model ci/ubuntu-core-desktop-26-amd64-dangerous.model \
    --base-snap "$s/core26-desktop-variant.snap" \
    --gadget-snap "$s/pc-desktop.snap" \
    --snapd-snap "$s/snapd.snap" \
    --snap "$s/accountsservice.snap" \
    --snap "$s/provd.snap" \
    --snap "$s/fprintd.snap" \
    --snap "$s/bolt.snap" \
    --snap "$s/geoclue.snap" \
    --snap "$s/colord.snap" \
    --snap "$s/ubuntu-desktop-a11y.snap" \
    --snap "$s/ubuntu-desktop-session.snap" \
    --snap "$s/gnome-desktop-runtime.snap" \
    --snap "$s/pipewire.snap" \
    --snap "$s/distrobox.snap" \
    --snap "$s/ubuntu-toolbox-seed.snap" \
    --snap "$s/ubuntu-desktop-init.snap" \
    --user lab --password lab --root-password lab --autologin \
    --ssh-authorized-keys "$out/key.pub" \
    "${revisions[@]}" \
    --build-dir "$out/build")
mv "$out/build/pc.img" "$out/pc.img"
cp "$out/build/seed.manifest" "$out/seed.manifest" 2>/dev/null || true
rm -rf "$out/build"
echo "$out/pc.img"
