#!/usr/bin/env bash
# Run the tree's dictation daemon (and Settings, and optionally one backend)
# on the host session, in place of the installed snap daemon. No snap build.
#
# Usage: dev/dev-up.sh up [--backend ADAPTER] [--no-config] [--no-build]
#                         [-- BACKEND_ARGS...]
#        dev/dev-up.sh down
#        dev/dev-up.sh status
#   make dev-up [ARGS="--backend fake"]     make dev-down
#
#   up      build myna-desktop and myna-config, stop the snap daemon, then
#           start the tree's daemon and Settings as systemd user units
#           (myna-dev-daemon, myna-dev-config), so they outlive this shell.
#           Backends: the ones the snap daemon is connected to, read from
#           their share under /var/snap/<snap>/common/share/provider.
#   --backend ADAPTER [-- ARGS...]
#           also run server/ from the tree as the speech backend
#           (myna-dev-backend), `python -m myna.server --adapter ADAPTER ARGS`,
#           replacing the installed speech backends. MYNA_DEV_PYTHON names
#           the interpreter (default python3, which needs only websockets and
#           numpy: enough for `fake`). A real adapter borrows an installed
#           snap's venv: MYNA_DEV_PYTHON=/snap/myna-whisper/current/bin/python3.
#   down    stop the units, restore the snap daemon and the IBus engine,
#           delete the scratch state.
#
# The tree daemon takes over the snap's control socket path, so the shortcut
# bound to /snap/bin/myna.toggle reaches it unchanged. Settings are the
# snap's own store (~/snap/myna/common), schemas the tree's.
#
# Without a systemd user manager (dev/nested-session.sh, CI) the processes are
# plain background children and `down` kills them by recorded pid.
#
#   MYNA_DEV_TARGET   cargo target dir (default client/target)
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
RT=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
STATE=$RT/myna-dev
SNAP_UNIT=snap.myna.myna.service
# The snap daemon's store, which the tree daemon shares so Settings and the
# snap see one set of preferences.
SNAP_CONFIG_DIR=$HOME/snap/myna/common/.config
BUS_NAME=com.canonical.Myna.Dictation
TARGET=${MYNA_DEV_TARGET:-$ROOT/client/target}
BIN=$TARGET/debug

die() { echo "dev-up: $*" >&2; exit 1; }

# die, with the end of the unit's output: the journal, or its log file.
die_unit() { # unit, message
    if have_systemd; then
        journalctl --user -u "$1" -n 15 --no-pager >&2 || true
    else
        tail -n 15 "$STATE/$1.log" >&2 || true
    fi
    die "$2"
}
say() { echo "dev-up: $*" >&2; }

have_systemd() {
    [ -z "${MYNA_DEV_NO_SYSTEMD:-}" ] && systemctl --user show-environment >/dev/null 2>&1
}

unit_active() { systemctl --user is-active --quiet "$1"; }

bus_owner_pid() {
    busctl --user status "$BUS_NAME" 2>/dev/null | sed -n 's/^PID=//p'
}

bus_owned() { [ -n "$(bus_owner_pid)" ]; }

wait_for() { # tenths, command...
    local tries=$1
    shift
    for _ in $(seq "$tries"); do
        "$@" >/dev/null 2>&1 && return 0
        sleep 0.1
    done
    return 1
}

# start_unit NAME [VAR=value ...] -- COMMAND [ARGS...]
start_unit() {
    local name=$1 env=()
    shift
    while [ "$1" != -- ]; do env+=("$1"); shift; done
    shift
    if have_systemd; then
        systemctl --user stop "$name.service" 2>/dev/null || true
        systemctl --user reset-failed "$name.service" 2>/dev/null || true
        local args=()
        for e in ${env[@]+"${env[@]}"}; do args+=("--setenv=$e"); done
        systemd-run --user --quiet --collect --unit="$name" \
            -p Restart=on-failure -p RestartSec=1 \
            ${args[@]+"${args[@]}"} "$@"
    else
        stop_unit "$name"
        # A shell started from a snap carries its SNAP_* variables, which the
        # daemon reads as "I am that snap".
        local scrub=()
        while IFS= read -r v; do scrub+=(-u "$v"); done < <(compgen -e | grep '^SNAP' || true)
        env ${scrub[@]+"${scrub[@]}"} ${env[@]+"${env[@]}"} setsid "$@" >"$STATE/$name.log" 2>&1 </dev/null &
        echo $! >"$STATE/$name.pid"
    fi
}

stop_unit() {
    local name=$1
    if have_systemd; then
        systemctl --user stop "$name.service" 2>/dev/null || true
        systemctl --user reset-failed "$name.service" 2>/dev/null || true
    fi
    if [ -f "$STATE/$name.pid" ]; then
        local pid
        pid=$(cat "$STATE/$name.pid")
        kill "$pid" 2>/dev/null || true
        rm -f "$STATE/$name.pid"
    fi
}

# The shares the snap daemon is connected to, as <snap>:<dir> lines.
connected_shares() {
    local snaps
    snaps=$(snap connections myna 2>/dev/null |
        awk '$2 == "myna:backend" && $3 != "-" { sub(/:.*/, "", $3); print $3 }')
    if [ -z "$snaps" ]; then
        for env in /var/snap/*/common/share/provider/provider.env; do
            [ -f "$env" ] || continue
            snaps+="$(echo "$env" | cut -d/ -f4)"$'\n'
        done
    fi
    for s in $snaps; do
        [ -f "/var/snap/$s/common/share/provider/provider.env" ] &&
            echo "$s:/var/snap/$s/common/share/provider"
    done
}

role_of() { sed -n 's/^ROLE=//p' "$1/provider.env"; }

cmd_up() {
    local backend="" backend_args=() config=1 build=1
    while [ $# -gt 0 ]; do
        case $1 in
        --backend) backend=${2:?--backend needs an adapter}; shift ;;
        --) shift; backend_args=("$@"); break ;;
        --no-config) config=0 ;;
        --no-build) build=0 ;;
        *) die "unknown option $1" ;;
        esac
        shift
    done
    local t0 t_build t_up
    t0=$(date +%s.%N)

    if [ "$build" = 1 ]; then
        local pkgs=(-p myna-desktop)
        [ "$config" = 1 ] && pkgs+=(-p myna-config)
        (cd "$ROOT/client" && CARGO_TARGET_DIR=$TARGET cargo build -q "${pkgs[@]}")
    fi
    [ -x "$BIN/myna-desktop" ] || die "no $BIN/myna-desktop (build it, or unset --no-build)"
    t_build=$(date +%s.%N)

    mkdir -p "$STATE/backends" "$STATE/schemas"
    chmod 700 "$STATE"

    # What `down` restores. Written once: a second `up` must not record the
    # tree daemon as the thing to restore.
    if [ ! -f "$STATE/saved" ]; then
        {
            if have_systemd && unit_active "$SNAP_UNIT"; then
                echo "snap_active=1"
            else
                echo "snap_active=0"
            fi
            echo "ibus_engine=$(ibus engine 2>/dev/null || true)"
        } >"$STATE/saved"
    fi

    # The XML goes beside the compiled file: Gio reads each key's summary from
    # it, and without it General shows key names for titles.
    cp "$ROOT"/client/data/glib-2.0/schemas/*.gschema.xml "$STATE/schemas/"
    glib-compile-schemas "$STATE/schemas"

    # The backend dir the daemon resolves per press: one entry per share. The
    # snap's is a bind mount only its namespace sees; the host reads the
    # provider's own directory, whose socket is world-connectable.
    find "$STATE/backends" -mindepth 1 -maxdepth 1 -exec rm -rf {} +
    local entry snap dir
    while IFS=: read -r snap dir; do
        [ -n "$snap" ] || continue
        if [ -n "$backend" ]; then
            case "$(role_of "$dir")" in text | voice) ;; *) continue ;; esac
        fi
        ln -s "$dir" "$STATE/backends/$snap"
    done < <(connected_shares)

    if [ -n "$backend" ]; then
        local py=${MYNA_DEV_PYTHON:-python3}
        mkdir -p "$STATE/backends/myna-dev-backend"
        entry=$STATE/backends/myna-dev-backend
        printf 'PROVIDER_ID=myna-dev-backend\nROLE=speech\nUNIX_SOCKET=myna.sock\n' \
            >"$entry/provider.env"
        # A system python3 with websockets before 13 (Ubuntu 24.04) gets the
        # aliases of dev/compat to the module names the server imports.
        local pypath=$ROOT/server/src
        "$py" -c 'import websockets.asyncio.server' 2>/dev/null || pypath+=:$ROOT/dev/compat
        start_unit myna-dev-backend "PYTHONPATH=$pypath" -- \
            "$py" -m myna.server --adapter "$backend" --socket "$entry/myna.sock" ${backend_args[@]+"${backend_args[@]}"}
        wait_for 100 test -S "$entry/myna.sock" || die_unit myna-dev-backend "backend made no socket"
    fi

    # The snap daemon holds the bus name; two daemons split the hotkey from
    # the UI. Its control socket path is reused below.
    if have_systemd && unit_active "$SNAP_UNIT"; then
        systemctl --user stop "$SNAP_UNIT"
    fi

    local control=$RT/myna-desktop.sock
    [ -d "$RT/snap.myna" ] && control=$RT/snap.myna/myna-desktop.sock
    rm -f "$control"
    start_unit myna-dev-daemon \
        "GSETTINGS_SCHEMA_DIR=$STATE/schemas" "MYNA_CONFIG_DIR=$SNAP_CONFIG_DIR" MYNA_DEBUG=1 -- \
        "$BIN/myna-desktop" --provider-dir "$STATE/backends" --control --control-socket "$control"
    wait_for 100 bus_owned ||
        die_unit myna-dev-daemon "the tree daemon never took $BUS_NAME"
    t_up=$(date +%s.%N)

    if [ "$config" = 1 ]; then
        if [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]; then
            start_unit myna-dev-config "GSETTINGS_SCHEMA_DIR=$STATE/schemas" -- "$BIN/myna-config"
        else
            say "no display: Settings not started"
        fi
    fi

    printf 'dev-up: daemon pid %s (tree %s), control %s\n' \
        "$(bus_owner_pid)" "$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo untracked)" "$control" >&2
    printf 'dev-up: build %.1fs, build end to daemon on the bus %.1fs\n' \
        "$(awk "BEGIN{print $t_build - $t0}")" "$(awk "BEGIN{print $t_up - $t_build}")" >&2
    say "logs: journalctl --user -fu myna-dev-daemon   restore: make dev-down"
}

cmd_down() {
    [ -d "$STATE" ] || say "no state: nothing started by dev-up (restoring the snap daemon anyway)"
    stop_unit myna-dev-config
    stop_unit myna-dev-daemon
    stop_unit myna-dev-backend

    # shellcheck disable=SC1091
    [ -f "$STATE/saved" ] && . "$STATE/saved"
    local snap_active=${snap_active:-1} ibus_engine=${ibus_engine:-}
    if [ "$snap_active" = 1 ] && have_systemd; then
        systemctl --user start "$SNAP_UNIT"
        wait_for 100 bus_owned || say "the snap daemon has not taken $BUS_NAME yet"
    fi
    # The tree daemon leaving drops the global engine to the first one.
    if [ -n "$ibus_engine" ] && [ "$(ibus engine 2>/dev/null)" != "$ibus_engine" ]; then
        ibus engine "$ibus_engine" >/dev/null 2>&1 || say "could not restore ibus engine $ibus_engine"
    fi
    rm -rf "$STATE"
    say "restored"
}

cmd_status() {
    echo "state dir   $STATE $([ -d "$STATE" ] && echo present || echo absent)"
    if have_systemd; then
        for u in "$SNAP_UNIT" myna-dev-daemon myna-dev-backend myna-dev-config; do
            printf '%-32s %s\n' "$u" "$(systemctl --user is-active "${u%.service}.service" 2>&1 || true)"
        done
    fi
    echo "bus owner   pid $(bus_owner_pid || true)"
    echo "ibus engine $(ibus engine 2>/dev/null || true)"
}

case ${1:-} in
up) shift; cmd_up "$@" ;;
down) cmd_down ;;
status) cmd_status ;;
*) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2 ;;
esac
