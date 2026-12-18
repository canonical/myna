#!/usr/bin/env bash
# Run a command in a session isolated from the host desktop's: a private
# session bus and a private, short XDG_RUNTIME_DIR.
#
# Usage: dev/nested-session.sh COMMAND [ARGS...]
#   e.g. dev/nested-session.sh gnome-shell --headless --wayland --no-x11 \
#            --virtual-monitor 1600x1000
#
# Every headless or nested GNOME Shell, and anything else that may start an
# accessibility bus, goes through this. A private bus alone is not enough:
# whatever starts on it D-Bus-activates its own at-spi-bus-launcher, which
# names its socket $XDG_RUNTIME_DIR/at-spi/bus$DISPLAY and unlinks whatever is
# there before binding (at-spi2-core 2.62). Sharing the host's runtime dir, it
# replaces the desktop's live a11y socket, and once it exits that path is dead:
# every new AT-SPI client on the desktop, Orca included, then fails to connect
# until the user logs out. The private runtime dir also keeps the nested
# Shell's wayland-N socket off the host's.
#
# The dir sits under /tmp, not the caller's TMPDIR: an AF_UNIX path must fit
# 108 bytes and the launcher silently runs without a socket past 100.
#
#   NESTED_SHARE_AUDIO=1   link the host's PipeWire and Pulse sockets in, for
#                          commands that need real audio
#   NESTED_KEEP=1          leave the runtime dir behind (its path is printed)
set -euo pipefail

[ $# -gt 0 ] || { sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }

HOST_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
RUNTIME_DIR=$(mktemp -d /tmp/myna-rt.XXXXXX)
chmod 700 "$RUNTIME_DIR"
echo "nested-session: XDG_RUNTIME_DIR=$RUNTIME_DIR" >&2

session=
cleanup() {
    local rc=$? unmount
    # dbus-run-session waits for the command, not its activated services.
    # All of them inherit a private process group, so stop that group before
    # removing the runtime dir. Never signal the caller's desktop services.
    trap - EXIT
    set +e
    if [ -n "$session" ]; then
        kill -TERM -- "-$session" 2>/dev/null
        for _ in {1..10}; do
            kill -0 -- "-$session" 2>/dev/null || break
            sleep 0.1
        done
        kill -KILL -- "-$session" 2>/dev/null
        wait "$session" 2>/dev/null
    fi
    if [ "${NESTED_KEEP:-}" != 1 ]; then
        # xdg-document-portal may leave its FUSE mount after the bus exits.
        # Unmount only our private doc path, never the host's portal mount.
        # Do not probe with mountpoint/stat: a disconnected FUSE mount
        # returns ENOTCONN there, falsely looking like an unmounted path.
        unmount=$(command -v fusermount3 || command -v fusermount)
        [ -z "$unmount" ] || "$unmount" -uz "$RUNTIME_DIR/doc" 2>/dev/null
        # Allow an in-flight portal exit to finish releasing the directory.
        for _ in {1..10}; do
            # A mount still there holds the user's real files.
            rm -rf --one-file-system "$RUNTIME_DIR" 2>/dev/null
            [ ! -e "$RUNTIME_DIR" ] && break
            sleep 0.1
        done
        [ ! -e "$RUNTIME_DIR" ] || echo "nested-session: could not remove $RUNTIME_DIR" >&2
    fi
    exit "$rc"
}
trap cleanup EXIT

if [ "${NESTED_SHARE_AUDIO:-}" = 1 ]; then
    for sock in pipewire-0 pipewire-0-manager; do
        if [ -S "$HOST_RUNTIME_DIR/$sock" ]; then
            ln -s "$HOST_RUNTIME_DIR/$sock" "$RUNTIME_DIR/$sock"
        fi
    done
    if [ -S "$HOST_RUNTIME_DIR/pulse/native" ]; then
        mkdir -p "$RUNTIME_DIR/pulse"
        ln -s "$HOST_RUNTIME_DIR/pulse/native" "$RUNTIME_DIR/pulse/native"
    fi
fi

# The host's display and bus addresses must not leak in: the nested command
# would talk to the real compositor, or reach the real session bus directly.
# Job control is off: the asynchronous child is not a process-group leader,
# so setsid makes its PID the session/group ID without forking a wrapper.
set +m
setsid env -u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u AT_SPI_BUS_ADDRESS \
    XDG_RUNTIME_DIR="$RUNTIME_DIR" \
    dbus-run-session -- "$@" <&0 &
session=$!
wait "$session"
