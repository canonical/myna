#!/usr/bin/env bash
# The lab host's noble build of myna-hud: the HUD needs libadwaita 1.6 and
# gtk4-layer-shell, which noble's archive lacks, and the snap that ships it
# builds against the gnome-46-2404 SDK (GTK 4.18, libadwaita 1.7). This
# builds the same way (a release build, as the snap) in the noble container, so the binary runs on a noble
# desktop against the gnome-46-2404 content snap's libraries, as the snap
# does. Not run by hand; check.sh runs it on the lab host.
# Usage: noble-hud-builder.sh ROOT NAME
# Leaves myna-hud and libgtk4-layer-shell.so.0 in ROOT/run/NAME/push-noble/.
set -euo pipefail
ROOT=$(realpath "$1") NAME=$2
BUILDER=lab-build-noble
UID_=$(id -u)
SDK=$ROOT/sdk-gnome46
LIB=usr/lib/x86_64-linux-gnu
LAYER_SHELL=v1.3.0
LAYER_SHELL_SHA=1ebb01ab14e98afd1727f68f64981c37bd23305b1f131f5667c02b94cf593192

if [ ! -d "$SDK/usr/include" ]; then
    work=$(mktemp -d "$ROOT/tmp/sdk.XXXXXX")
    (cd "$work" && snap download gnome-46-2404-sdk --channel=latest/stable >/dev/null \
        && unsquashfs -q -d "$SDK.new" gnome-46-2404-sdk_*.snap >/dev/null)
    rm -rf "$work"
    mv "$SDK.new" "$SDK"
fi

lxc start "$BUILDER" </dev/null 2>/dev/null || true
for _ in $(seq 60); do lxc exec "$BUILDER" -- true </dev/null 2>/dev/null && break; sleep 1; done
lxc exec "$BUILDER" -- sh -c 'dpkg -s meson ninja-build libwayland-dev wayland-protocols >/dev/null 2>&1 || {
    apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
        build-essential pkg-config clang meson ninja-build libwayland-dev wayland-protocols; }' </dev/null

inbuilder() {
    lxc exec "$BUILDER" --user "$UID_" --group "$UID_" --env HOME="$HOME" \
        --env PATH="$HOME/.cargo/bin:/usr/bin:/bin" \
        --env PKG_CONFIG_SYSROOT_DIR="$SDK" \
        --env PKG_CONFIG_PATH="$SDK/$LIB/pkgconfig:$SDK/usr/share/pkgconfig" \
        --env RUSTFLAGS="-C link-arg=-Wl,-rpath-link,$SDK/$LIB" \
        --env CARGO_TARGET_DIR="$ROOT/target-noble-hud" --env TMPDIR="$ROOT/tmp" -- "$@" </dev/null
}

# gtk4-layer-shell is built as the snap builds it, into the SDK tree so the
# sysroot-relative pkg-config finds it.
if [ ! -e "$SDK/$LIB/libgtk4-layer-shell.so.0" ]; then
    # The SDK's .pc files name its snap path, which the sysroot prefixes.
    mkdir -p "$SDK/snap/gnome-46-2404-sdk"
    ln -sfn "$SDK" "$SDK/snap/gnome-46-2404-sdk/current"
    [ -e "$SDK/usr/bin/wayland-scanner" ] || ln -s /usr/bin/wayland-scanner "$SDK/usr/bin/wayland-scanner"
    src=$ROOT/tmp/gtk4-layer-shell
    rm -rf "$src" && mkdir -p "$src"
    curl -fsSL "https://github.com/wmww/gtk4-layer-shell/archive/refs/tags/$LAYER_SHELL.tar.gz" -o "$src.tgz"
    echo "$LAYER_SHELL_SHA  $src.tgz" | sha256sum -c - >/dev/null
    tar -xzf "$src.tgz" -C "$src" --strip-components=1
    inbuilder sh -c "cd $src && meson setup build --prefix=/usr --libdir=lib/x86_64-linux-gnu --buildtype=release \
        -Dintrospection=false -Dvapi=false -Ddocs=false -Dexamples=false -Dtests=false >/dev/null \
        && DESTDIR=$SDK meson install -C build >/dev/null"
    rm -rf "$src" "$src.tgz"
fi

mkdir -p "$ROOT/run/$NAME/push-noble"
inbuilder sh -c "cd $ROOT/src/$NAME/client && cargo build -q --release -p myna-hud --bin myna-hud \
    && cp $ROOT/target-noble-hud/release/myna-hud $ROOT/run/$NAME/push-noble/"
cp -L "$SDK/$LIB/libgtk4-layer-shell.so.0" "$ROOT/run/$NAME/push-noble/"
