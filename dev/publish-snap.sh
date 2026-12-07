#!/bin/bash
# Upload a packed snap and every component it declares, and release them.
#
#   dev/publish-snap.sh <snap-dir> <channel>
#
# The version is the one the last pack staged (dev/stage-version.sh), so the
# files are that pack's. Components come from snapcraft.yaml, not a glob: a
# .comp left by a component since removed is never uploaded. A -dirty build is
# refused, as no commit reproduces it.
#
# A directory holding a `released-revision` file (what snaps.yml stages when
# the store already has a build of the same inputs) is not uploaded: that
# revision, with the components it carries, is released to the channel.
# After an upload the revision is written to the same file.
set -euo pipefail

snap_dir="$(cd "$1" && pwd)"
channel=$2
yaml="$snap_dir/snap/snapcraft.yaml"

name=$(awk '/^name:/ {print $2; exit}' "$yaml")
if [[ -f $snap_dir/released-revision ]]; then
    revision=$(<"$snap_dir/released-revision")
    [[ $revision =~ ^[0-9]+$ ]] || { echo "publish-snap: bad revision '$revision'" >&2; exit 1; }
    exec snapcraft release "$name" "$revision" "$channel"
fi
version=$(sed -n 's/.*release version="\([^"]*\)".*/\1/p' "$snap_dir/version/version.metainfo.xml")
if [[ $version == *-dirty ]]; then
    echo "publish-snap: refusing $name $version, built from uncommitted changes" >&2
    exit 1
fi

args=("${name}_${version}_$(dpkg --print-architecture).snap")
while read -r component; do
    args+=(--component "$component=$name+$component.comp")
done < <(awk '/^components:/ {c = 1; next} c && /^[^ #]/ {c = 0}
              c && /^  [a-z0-9-]+:/ {sub(/:.*/, ""); print $1}' "$yaml")

cd "$snap_dir"
log=$(mktemp)
trap 'rm -f "$log"' EXIT
set -x
snapcraft upload --release "$channel" "${args[@]}" 2>&1 | tee "$log"
set +x

# snapcraft exits 0 and says "released" even when the store's review
# failed; the last Status line is the store's verdict. On "ready to
# release!" snapcraft releases the revision itself.
status=$(grep -a '^Status: ' "$log" | tail -n 1)
if [[ $status != "Status: released" && $status != "Status: ready to release!" ]]; then
    echo "publish-snap: the store did not release $name: ${status:-no status}" >&2
    exit 1
fi
# "Revision N of 'x' created" (older snapcraft), "Revision N created for 'x'".
# Without the number no later push can reuse this revision: fail loudly
# rather than leave an empty released-revision.
sed -n "s/^Revision \([0-9][0-9]*\)\( of\| created for\) '$name'.*/\1/p" "$log" | tail -n 1 >"$snap_dir/released-revision"
if [[ ! -s $snap_dir/released-revision ]]; then
    echo "::error::publish-snap: no revision number for $name in snapcraft's output; snaps.yml could never reuse it" >&2
    rm -f "$snap_dir/released-revision"
    exit 1
fi
