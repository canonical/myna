#!/usr/bin/env bash
# Build the Flatpak from the working tree: `make flatpak`.
#
# Two phases, so the build proper is offline by construction: fetch every
# source the manifest and flatpak/*-sources.json pin (the only network use),
# then build with downloads disabled; flatpak-builder gives no module network
# access. Needs flatpak-builder and the runtime, SDK and extensions of the
# manifest (--install-deps-from fetches them from flathub on first use). The
# result is a local repo in flatpak/build/repo and each tree in
# flatpak/build/NAME; nothing is published or installed.
#
# The runtime, SDK and SDK extensions are pinned by commit in flatpak/pins
# (`--pin` rewrites it from what is installed): the fetch phase installs each
# at its commit and the build refuses to start on any other.
#
# Usage: dev/flatpak-build.sh [--install|--pin]    # --install: flatpak --user install it
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
build=$root/flatpak/build
# The app, then its extensions: the Parakeet and Whisper engines and a model each.
manifests=(com.canonical.Myna engine-parakeet model-parakeet-int8 engine-whisper model-tiny-ct2)
refs=(com.canonical.Myna com.canonical.Myna.Engine.parakeet com.canonical.Myna.Model.parakeet-int8
    com.canonical.Myna.Engine.whisper com.canonical.Myna.Model.tiny-ct2)

python3 "$root/flatpak/sources.py" --check
pins=$root/flatpak/pins

if [ "${1:-}" = --pin ]; then
    while read -r ref _; do
        echo "$ref $(flatpak --user info --show-commit "$ref")"
    done < <(grep -v '^#' "$pins" | grep .) > "$pins.new"
    { grep '^#' "$pins"; cat "$pins.new"; } > "$pins.tmp" && mv "$pins.tmp" "$pins" && rm "$pins.new"
    exit 0
fi

# pin_runtimes check|fetch: every ref at the commit flatpak/pins names.
pin_runtimes() {
    local ref commit have
    while read -r ref commit; do
        have=$(flatpak --user info --show-commit "$ref" 2>/dev/null || true)
        if [ "$have" != "$commit" ] && [ "$1" = fetch ]; then
            flatpak --user info "$ref" >/dev/null 2>&1 || flatpak --user install -y --noninteractive flathub "$ref"
            flatpak --user update -y --noninteractive --commit="$commit" "$ref"
            have=$(flatpak --user info --show-commit "$ref")
        fi
        [ "$have" = "$commit" ] || { echo "flatpak: $ref is at ${have:-nothing}, flatpak/pins says $commit" >&2; exit 1; }
    done < <(grep -v '^#' "$pins" | grep .)
}

# The tree as it is (tracked files, edits included), without target/ or .git.
rm -rf "$build/src" && mkdir -p "$build/src"
(cd "$root" && git ls-files -z --cached --others --exclude-standard | tar --null -T - --ignore-failed-read -cf -) | tar -xf - -C "$build/src"
# The sandbox has no git history: the version, as dev/version.sh derives it, is staged.
echo "${MYNA_VERSION:-$("$root/dev/version.sh")}" > "$build/src/client/.version"

# FLATPAK_BUILDER_ARGS: extra flags (--disable-cache for a build from nothing).
# shellcheck disable=SC2206 # FLATPAK_BUILDER_ARGS is a word list
builder=(flatpak-builder ${FLATPAK_BUILDER_ARGS:-} --user --state-dir="$build/state")
# FLATPAK_PHASE=fetch|build runs one of the two (the lab cuts the network between them).
phase=${FLATPAK_PHASE:-all}
if [ "$phase" = all ] || [ "$phase" = fetch ]; then pin_runtimes fetch; else pin_runtimes check; fi
# The extensions are built on the app (their runtime), installed from the repo.
install_app() {
    flatpak --user remote-add --if-not-exists --no-gpg-verify myna-local "file://$build/repo"
    flatpak --user install -y --noninteractive --reinstall myna-local com.canonical.Myna
}
for name in "${manifests[@]}"; do
    manifest=$root/flatpak/$name.yaml
    # An extension's runtime is the app, which no remote has: the runtimes it
    # needs are the pinned ones.
    deps=()
    [ "$name" != "${manifests[0]}" ] || deps=(--install-deps-from=flathub)
    if [ "$phase" = all ] || [ "$phase" = fetch ]; then
        "${builder[@]}" "${deps[@]}" --download-only --force-clean "$build/$name" "$manifest"
    fi
    if [ "$phase" = all ] || [ "$phase" = build ]; then
        [ "$name" = "${manifests[0]}" ] || install_app
        "${builder[@]}" "${deps[@]}" --disable-download --disable-updates --force-clean --repo="$build/repo" "$build/$name" "$manifest"
    fi
done
if [ "${1:-}" = --install ]; then
    flatpak --user remote-add --if-not-exists --no-gpg-verify myna-local "file://$build/repo"
    flatpak --user install -y --noninteractive --reinstall myna-local "${refs[@]}"
fi
