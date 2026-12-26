#!/usr/bin/env bash
# The lab host's noble build: what the host's own toolchain links against is
# too new for the noble VMs (glibc 2.43 symbols), so their binaries are built
# in a noble container that shares the lab's directories and the host's Rust
# toolchain. Not run by hand; check.sh runs it on the lab host.
# Usage: noble-builder.sh ROOT NAME "PACKAGE --bin NAME ..." "NAME ..."
# Leaves the binaries in ROOT/run/NAME/push-noble/.
set -euo pipefail
ROOT=$(realpath "$1") NAME=$2 CARGO_ARGS=$3 FILES=$4
BUILDER=lab-build-noble
UID_=$(id -u)
if ! lxc info "$BUILDER" >/dev/null 2>&1; then
    # Containers live on the zfs pool, like every lab VM.
    lxc init "${MYNA_LAB_NOBLE_IMAGE:-ubuntu:24.04}" "$BUILDER" -s "${E2E_POOL:-vms}" </dev/null
    lxc config set "$BUILDER" raw.idmap "both $UID_ $UID_" </dev/null
    lxc config device add "$BUILDER" root-dirs disk source="$ROOT" path="$ROOT" </dev/null
    lxc config device add "$BUILDER" rustup disk source="$HOME/.rustup" path="$HOME/.rustup" </dev/null
    lxc config device add "$BUILDER" cargo disk source="$HOME/.cargo" path="$HOME/.cargo" </dev/null
fi
lxc start "$BUILDER" </dev/null 2>/dev/null || true
for _ in $(seq 60); do lxc exec "$BUILDER" -- true </dev/null 2>/dev/null && break; sleep 1; done
# The build dependencies the workspace needs on noble; a no-op once there.
lxc exec "$BUILDER" -- sh -c 'dpkg -s libadwaita-1-dev blueprint-compiler >/dev/null 2>&1 || {
    apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq build-essential pkg-config clang \
        libpipewire-0.3-dev libasound2-dev libssl-dev libglib2.0-dev libgtk-4-dev libadwaita-1-dev \
        libsoup-3.0-dev libdbus-1-dev libxkbcommon-dev libx11-dev libpulse-dev blueprint-compiler; }' </dev/null
mkdir -p "$ROOT/run/$NAME/push-noble"
lxc exec "$BUILDER" --user "$UID_" --group "$UID_" --env HOME="$HOME" --env PATH="$HOME/.cargo/bin:/usr/bin:/bin" \
    --env CARGO_TARGET_DIR="$ROOT/target-noble" --env TMPDIR="$ROOT/tmp" -- \
    sh -c "cd $ROOT/src/$NAME/client && cargo build -q $CARGO_ARGS && for b in $FILES; do cp \$(ls $ROOT/target-noble/debug/\$b $ROOT/target-noble/debug/examples/\$b 2>/dev/null | head -n 1) $ROOT/run/$NAME/push-noble/; done" </dev/null
