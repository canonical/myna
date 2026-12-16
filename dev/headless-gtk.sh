#!/usr/bin/env bash
# Run a GTK test command on a headless display of its own, off the desktop.
#
# Usage: dev/headless-gtk.sh [--x11 | --wayland] [--shards N] COMMAND [ARGS...]
# Sharding requires one libtest binary and a trailing `--`. Enumerate it once,
# partition exact names round-robin, then check each shard's results against
# its manifest. Each process has its own display, bus and runtime directory.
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
if [ "${1:-}" = --shards ]; then
    if [ $# -lt 2 ]; then
        echo 'headless-gtk: invalid shard count' >&2
        exit 2
    fi
    shards=$2
    shift 2
    [[ $shards =~ ^[1-9][0-9]*$ ]] || { echo 'headless-gtk: invalid shard count' >&2; exit 2; }
    if [ $# -lt 2 ] || [ "${*: -1}" != -- ]; then
        echo 'headless-gtk: sharded command must end with --' >&2
        exit 2
    fi
    label="${*:1:$#-1}"
    work=$(mktemp -d)
    pids=()
    trap 'rm -rf "$work"' EXIT
    trap 'kill "${pids[@]}" 2>/dev/null || :; wait || :; exit 130' INT TERM
    # Listing builds once before any displays start, using the same features
    # and coverage cfg as the run, not a plain build's (different) test list.
    "$@" --list --format terse >"$work/list"
    LC_ALL=C sort < <(sed -n 's/: test$//p' "$work/list") >"$work/expected"
    count=$(wc -l <"$work/expected")
    if [ "$count" -lt "$shards" ] || [ -n "$(uniq -d "$work/expected")" ]; then
        echo "headless-gtk: [$backend $label] $count tests cannot form $shards nonempty unique shards" >&2
        exit 1
    fi
    # Keep the command separate from the shard index, and force captured,
    # pretty output so diagnostics cannot split a test's result line.
    run_shard() {
        local shard=$1 rc=0
        shift
        local -a names
        awk -v shard="$shard" -v shards="$shards" '(NR-1) % shards == shard-1' \
            "$work/expected" >"$work/expected.$shard"
        mapfile -t names <"$work/expected.$shard"
        "$here/headless-gtk.sh" "--$backend" "$@" \
            --exact "${names[@]}" --test-threads=1 --format pretty --show-output \
            >"$work/log.$shard" 2>"$work/stderr.$shard" || rc=$?
        awk -v prefix="[$backend $label shard $shard/$shards] " \
            '{print prefix $0}' "$work/stderr.$shard" "$work/log.$shard"
        # Native toolkit diagnostics can write to stdout too, between
        # libtest's name and verdict. Serial tests let us pair a pending
        # name with its standalone verdict without accepting missing tests.
        awk '
            /^(successes|failures):$/ || /^test result: / { exit }
            /^test .* \.\.\. / {
                name = $0
                sub(/^test /, "", name)
                sub(/ \.\.\. .*/, "", name)
                sub(/ - should panic$/, "", name)
                if ($0 ~ / \.\.\. (ok|FAILED|ignored)(,.*)?$/) {
                    print name; name = ""
                }
                next
            }
            /^(ok|FAILED|ignored)(,.*)?$/ && name != "" {
                print name; name = ""
            }
        ' "$work/log.$shard" | LC_ALL=C sort >"$work/results.$shard"
        if ! diff -u "$work/expected.$shard" "$work/results.$shard" || \
            grep -qE 'skipped: set MYNA_(CONFIG|HUD)_GTK_TESTS' "$work/log.$shard" "$work/stderr.$shard"; then
            rc=1
        fi
        if [ "$rc" != 0 ]; then
            echo "headless-gtk: [$backend $label shard $shard/$shards] failed (exit $rc or manifest mismatch)" >&2
        fi
        return "$rc"
    }
    for ((shard=1; shard<=shards; shard++)); do
        run_shard "$shard" "$@" &
        pids+=("$!")
    done
    rc=0
    for pid in "${pids[@]}"; do
        wait "$pid" || rc=1
    done
    LC_ALL=C sort "$work"/results.* >"$work/results"
    diff -u "$work/expected" "$work/results" || rc=1
    echo "headless-gtk: [$backend $label] verified $count results against listed tests across $shards shards (status $rc)"
    exit "$rc"
fi
[ $# -gt 0 ] || { sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }

exec "$here/nested-session.sh" "$here/headless-gtk.sh" --inner "$backend" "$@"
