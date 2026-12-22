#!/bin/sh
# Succeed once every snap a release publishes serves <version> on latest/edge,
# on each architecture snaps.yml builds it for (dev/snap-arches.sh). The
# release PPA's upload waits for this (.kb/releasing.md), and
# dev/release-ready.sh runs it first. Exits 1 naming the snaps that lag, and 2
# when the store cannot be read. Publishes nothing.
#
#   dev/release-snaps.sh <X.Y.Z>
set -eu
version=$1
root=$(cd "$(dirname "$0")/.." && pwd)
lagging=0

lag() {
    echo "not yet: $1"
    lagging=1
}

snaps=$(sed -n 's/^ *snap: \[\(.*\)\]$/\1/p' "$root/.github/workflows/snaps.yml" | head -n 1 | tr -d ',')
[ -n "$snaps" ] || { echo "error: no snap list in snaps.yml" >&2; exit 2; }
for snap in $snaps; do
    name=$(awk '/^name:/ {print $2; exit}' "$root/$snap-snap/snap/snapcraft.yaml")
    info=$(curl -fsS --max-time 60 -H 'Snap-Device-Series: 16' \
        "https://api.snapcraft.io/v2/snaps/info/$name?fields=version") || exit 2
    for arch in $("$root/dev/snap-arches.sh" "$snap"); do
        served=$(echo "$info" | jq -r --arg arch "$arch" '[."channel-map"[]
            | select(.channel.track == "latest" and .channel.name == "edge" and .channel.architecture == $arch)
            | .version] | first // "nothing"')
        [ "$served" = "$version" ] || lag "$name on $arch serves $served"
    done
done

[ "$lagging" = 0 ] || exit 1
echo "ready: every snap serves $version on latest/edge"
