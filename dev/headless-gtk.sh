#!/usr/bin/env bash
# Run a GTK test command on a headless display of its own, off the desktop.
#
# Usage: dev/headless-gtk.sh [--x11 | --wayland] COMMAND [ARGS...]
#   --x11      Xvfb (the default)
#   --wayland  a headless mutter, the compositor our users run
#   e.g. MYNA_CONFIG_GTK_TESTS=1 dev/headless-gtk.sh --wayland \
#            cargo test -p myna-config --lib -- --test-threads=1
#
# The command runs inside dev/nested-session.sh's private bus and runtime
# dir, with the backend forced through GDK_BACKEND. A bare `xvfb-run` leaves
# WAYLAND_DISPLAY set and GTK prefers Wayland, so tests painted real windows
# on the desktop and read its compositor and portal, and passed or failed by
# what the desktop happened to show.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)

if [ "${1:-}" = --inner ]; then
    shift
    backend=$1
    shift
    case $backend in
    x11)
        exec env GDK_BACKEND=x11 \
            xvfb-run -a -s "-screen 0 1024x768x24" "$@"
        ;;
    wayland)
        log=$XDG_RUNTIME_DIR/mutter.log
        mutter --headless --wayland --no-x11 \
            --virtual-monitor 1024x768 >"$log" 2>&1 &
        compositor=$!
        trap 'kill "$compositor" 2>/dev/null; wait "$compositor" 2>/dev/null' EXIT
        socket=
        for _ in $(seq 100); do
            socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s \
                -name 'wayland-*' -printf '%f\n' | head -n1)
            [ -n "$socket" ] && break
            kill -0 "$compositor" 2>/dev/null || break
            sleep 0.1
        done
        if [ -z "$socket" ]; then
            echo "headless-gtk: mutter made no Wayland socket" >&2
            cat "$log" >&2
            exit 1
        fi
        rc=0
        WAYLAND_DISPLAY=$socket GDK_BACKEND=wayland "$@" || rc=$?
        exit "$rc"
        ;;
    esac
fi

backend=x11
case ${1:-} in
--x11) shift ;;
--wayland) backend=wayland; shift ;;
esac
[ $# -gt 0 ] || { sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }

exec "$here/nested-session.sh" "$here/headless-gtk.sh" --inner "$backend" "$@"
