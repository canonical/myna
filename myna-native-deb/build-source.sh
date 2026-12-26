#!/bin/sh
# Stage the `myna` Debian source package (the native stack: daemon, CLI and
# providers, packaged from `make install`) from the committed tree.
#
#   myna_<upstream>.orig.tar.xz   reproducible: git archive + cargo vendor
#   myna-<upstream>/              the unpacked source with debian/ applied,
#                                 ready for `sbuild` run from inside it
#
# Output goes under target/deb-native/<series>/. <upstream> is dev/version.sh's.
# Settings, the schema, the desktop entry, the Shell extension and the HUD
# host stay in the myna-config source package (myna-config-deb/): this one
# ships none of their files, so the two coexist.
#
# SERIES=<name> targets a series (default resolute). Reads HEAD, not the
# working tree.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
series=${SERIES:-resolute}

if [ -n "$(git -C "$root" status --porcelain -- client install server/src/myna text-snap/models translation-snap/models myna-native-deb)" ]; then
    echo "warning: uncommitted changes under what this packs are not staged (git archive reads HEAD)" >&2
fi

upstream=$("$root/dev/version.sh")
commit_time=$(git -C "$root" log -1 --format=%ct)
version="$upstream-1~$(ubuntu-distro-info --series="$series" -r | sed 's/ LTS$//')~native1"
out=${1:-$root/target/deb-native/$series}
stage="$out/myna-$upstream"

rm -rf "$out"
mkdir -p "$stage"
git -C "$root" archive HEAD LICENSE install client/Cargo.toml client/Cargo.lock client/build-support client/data \
    client/myna-core client/myna-graphs client/myna-settings client/myna-platform client/myna-platform-linux \
    client/myna-freedesktop client/myna-audio client/myna-control client/myna-orchestrator client/myna-providers \
    client/myna-cli client/myna-desktop client/myna-hud client/myna-captions client/myna-text client/myna-piper \
    client/myna-diarization client/myna-clock server/src/myna text-snap/models translation-snap/models \
    | tar -x -C "$stage"
# The workspace sits at the top of the source, as install.sh expects client/.
echo "$upstream" > "$stage/client/.version"

members='members = ["myna-control", "myna-core", "myna-graphs", "myna-settings", "myna-platform", "myna-platform-linux", "myna-freedesktop", "myna-audio", "myna-orchestrator", "myna-providers", "myna-cli", "myna-desktop", "myna-hud", "myna-captions", "myna-text", "myna-piper", "myna-diarization", "myna-clock"]'
if [ "$(grep -c '^members = ' "$stage/client/Cargo.toml")" != 1 ]; then
    echo "error: expected exactly one workspace members line in client/Cargo.toml" >&2
    exit 1
fi
sed -i "s/^members = .*/$members/" "$stage/client/Cargo.toml"

# Tests that read the repository (snapcraft.yaml, docs, dev/) have nothing to read here.
for f in $(grep -rlE 'snapcraft\.yaml|CARGO_MANIFEST_DIR.*\.\./\.\./(dev|docs|[a-z]+-snap)' "$stage"/client/*/tests 2>/dev/null || true); do rm "$f"; done

(cd "$stage/client" && cargo vendor-filterer \
    --platform=x86_64-unknown-linux-gnu \
    --platform=aarch64-unknown-linux-gnu \
    --exclude-crate-path='gettext-sys#gettext-*.tar.xz' \
    --exclude-crate-path='libloading#tests/*.dll' \
    ../vendor >/dev/null)
(cd "$stage/client" && cargo metadata --offline --locked --format-version 1 >/dev/null)

tar -C "$out" -cJf "$out/myna_$upstream.orig.tar.xz" \
    --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$commit_time" \
    "myna-$upstream"

cp -a "$here/debian" "$stage/debian"
cat > "$stage/debian/changelog" <<CHANGELOG
myna ($version) $series; urgency=medium

  * Native packaging of the Myna stack: daemon, status indicator, live
    captions, command line, text, voice and speaker providers and the model
    fetcher, built from the packaging-neutral install.

 -- Charles <charles05@canonical.com>  $(date -u -R -d "@$commit_time")
CHANGELOG
python3 "$root/myna-config-deb/vendor-copyright.py" "$stage/vendor" "$here/debian/copyright.in" > "$stage/debian/copyright"
rm "$stage/debian/copyright.in"

echo "$stage"
