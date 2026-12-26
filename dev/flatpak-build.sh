#!/usr/bin/env bash
# Build the Flatpak from the working tree: `make flatpak`.
#
# Two phases, so the build proper is offline by construction: fetch every
# source the manifest and flatpak/*-sources.json pin (the only network use),
# then build with downloads disabled; flatpak-builder gives no module network
# access. Needs flatpak-builder and the runtime, SDK and extensions of the
# manifest (--install-deps-from fetches them from flathub on first use). The
# result is a local repo in flatpak/build/repo and the app tree in
# flatpak/build/app; nothing is published or installed.
#
# Usage: dev/flatpak-build.sh [--install]    # --install: flatpak --user install it
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
build=$root/flatpak/build
manifest=$root/flatpak/com.canonical.Myna.yaml

python3 "$root/flatpak/sources.py" --check

# The tree as it is (tracked files, edits included), without target/ or .git.
rm -rf "$build/src" && mkdir -p "$build/src"
(cd "$root" && git ls-files -z --cached --others --exclude-standard | tar --null -T - --ignore-failed-read -cf -) | tar -xf - -C "$build/src"
# The sandbox has no git history: the version, as dev/version.sh derives it, is staged.
echo "${MYNA_VERSION:-$("$root/dev/version.sh")}" > "$build/src/client/.version"

# FLATPAK_BUILDER_ARGS: extra flags (--disable-cache for a build from nothing).
builder=(flatpak-builder ${FLATPAK_BUILDER_ARGS:-} --user --state-dir="$build/state" --install-deps-from=flathub)
# FLATPAK_PHASE=fetch|build runs one of the two (the lab cuts the network between them).
phase=${FLATPAK_PHASE:-all}
if [ "$phase" = all ] || [ "$phase" = fetch ]; then
    "${builder[@]}" --download-only --force-clean "$build/app" "$manifest"
fi
if [ "$phase" = all ] || [ "$phase" = build ]; then
    "${builder[@]}" --disable-download --disable-updates --force-clean --repo="$build/repo" "$build/app" "$manifest"
fi
if [ "${1:-}" = --install ]; then
    flatpak --user remote-add --if-not-exists --no-gpg-verify myna-local "file://$build/repo"
    flatpak --user install -y --noninteractive --reinstall myna-local com.canonical.Myna
fi
