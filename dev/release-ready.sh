#!/bin/sh
# Succeed once everything a release publishes serves <version>, which is when
# its draft GitHub Release may go public (.kb/releasing.md).
#
#   dev/release-ready.sh <X.Y.Z>
#
# The snaps are the ones snaps.yml builds, on the store's edge channel for
# each architecture snaps.yml builds them for (dev/snap-arches.sh). The deb is ready when the PPA publishes no myna-config
# binary of another version, so a series or architecture still building, or
# one left behind on an old version, holds the release back. Exits 1 when
# something lags, naming it, and 2 when the store or Launchpad cannot be read.
set -eu
version=$1
root=$(cd "$(dirname "$0")/.." && pwd)
ppa='~canonical-desktop-team/+archive/ubuntu/myna'
lagging=0

lag() {
    echo "not yet: $1"
    lagging=1
}

"$root/dev/release-snaps.sh" "$version" || case $? in
    1) lagging=1 ;;
    *) exit 2 ;;
esac

# The nonce defeats the cache anonymous Launchpad reads are served from.
binaries=$(curl -fsS --max-time 60 "https://api.launchpad.net/devel/$ppa?ws.op=getPublishedBinaries&binary_name=myna-config&exact_match=true&status=Published&nonce=$$") || exit 2
count=$(echo "$binaries" | jq '.entries | length')
[ "$count" -gt 0 ] || lag "the PPA publishes no myna-config"
stale=$(echo "$binaries" | jq -r --arg v "$version-" '.entries[]
    | select(.binary_package_version | startswith($v) | not)
    | "\(.distro_arch_series_link | split("/")[-2:] | join("/")) serves \(.binary_package_version)"')
[ -z "$stale" ] || echo "$stale" | while read -r line; do echo "not yet: PPA $line"; done
[ -z "$stale" ] || lagging=1

[ "$lagging" = 0 ] || exit 1
echo "ready: the store and the PPA serve $version"
