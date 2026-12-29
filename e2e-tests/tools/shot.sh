#!/bin/bash
# Run Myna Settings inside an e2e VM, drive it through AT-SPI
# (shot-driver.py) and leave screenshots and logs in ./out. By default the
# app runs under its own Xvfb (x11, 1100x800, or SHOT_SCREEN) on the autologin user's real
# session bus: a Wayland desktop cannot be photographed from inside.
# `--display real` runs it on the X11 session's own display instead, so the
# screenshots show the real desktop (panel, theme, pill, notifications).
# run-suite.sh pushes this directory and the binary to ~/myna-shot and runs
# it as the user (suites/lib.sh `shot`).
#
# Usage: shot.sh [--display xvfb|real] [--polkit allow|deny|cancel|stall] [--monitor NAME] [--lang LOCALE] [step ...]
#   --display D     xvfb (default) or real (DISPLAY and XAUTHORITY from the
#                   caller; an X11 desktop session)
#   --polkit MODE   answer snapd's and the pkexec --apply-plan and --set-up
#                   prompts with a temporary rule; cancel answers through
#                   cancel-agent.py, like pressing Cancel; stall asks and
#                   never answers (cancel-agent.py --hold), a prompt nobody sees
#   --monitor NAME  log processes, snapd changes and the journal to
#                   out/NAME-{monitor,journal}.log
#   --lang LOCALE   run the app in LOCALE (LANG) instead of the session's;
#                   catalogs in ./locale/<lang>/LC_MESSAGES/myna-config.mo, if
#                   the suite pushed some, are the app's (a tree build has
#                   none installed)
# MYNA_CATCH_CRITICAL=1 in the environment runs the app under gdb with GLib
# criticals fatal. A critical stops it there and the backtrace of every
# thread is kept as out/critical-backtrace-N.txt (the app's own log stays in
# out/app.log).
# Steps: see shot-driver.py.
set -uo pipefail
cd "$(dirname "$0")" || exit 2
mode=none monitor='' lang='' display=xvfb
while [ $# -gt 0 ]; do
    case $1 in
        --polkit) mode=$2; shift 2 ;;
        --monitor) monitor=$2; shift 2 ;;
        --lang) lang=$2; shift 2 ;;
        --display) display=$2; shift 2 ;;
        *) break ;;
    esac
done
case $mode in none|allow|deny|cancel|stall) ;; *) echo "shot.sh: bad --polkit $mode" >&2; exit 2 ;; esac
case $display in xvfb|real) ;; *) echo "shot.sh: bad --display $display" >&2; exit 2 ;; esac
rule=/etc/polkit-1/rules.d/49-myna-shot.rules
monitor_pids=()
mkdir -p out
glib-compile-schemas schemas/
# The session's environment, as a desktop launch hands it to an app: the data
# dirs (the myna-config deb's extension copy is under /usr/share/gnome, which
# only the GNOME session lists) and the desktop, which picks Myna's platform
# profile. On the real display the input method, session type and the display
# itself come too (a Wayland session's X display is not in a plain ssh or lxc
# exec environment).
vars='XDG_DATA_DIRS\|XDG_CURRENT_DESKTOP'
[ "$display" = xvfb ] || vars="$vars\\|XDG_SESSION_TYPE\\|GTK_IM_MODULE\\|QT_IM_MODULE\\|XMODIFIERS\\|DISPLAY\\|XAUTHORITY"
eval "$(systemctl --user show-environment | sed -n "s/^\\($vars\\)=/export \\1=/p")"

cleanup() {
    sudo rm -f "$rule"
    if [ ${#monitor_pids[@]} -gt 0 ]; then
        # A root executor outlives the app: keep logging until it is gone.
        for _ in $(seq 450); do pgrep -u root -x myna-config >/dev/null || break; sleep 2; done
        sudo journalctl --sync
        sleep 1
        sudo kill "${monitor_pids[@]}" 2>/dev/null
    fi
}
trap cleanup EXIT

if [ "$mode" != none ]; then
    case $mode in allow) result=YES ;; deny) result=NO ;; cancel | stall) result=AUTH_ADMIN ;; esac
    # A binary outside /usr/bin carries no Myna action, so pkexec asks for
    # org.freedesktop.policykit.exec: answered for this binary only.
    sudo tee "$rule" >/dev/null <<RULES
polkit.addRule(function(action, subject) {
    if (subject.user != "$USER") return polkit.Result.NOT_HANDLED;
    if (action.id == "org.freedesktop.policykit.exec" &&
        action.lookup("program") == "/rules-loaded-$$")
        return polkit.Result.YES;
    if (action.id.indexOf("io.snapcraft.snapd.") == 0 ||
        action.id == "com.canonical.Myna.Config.apply-plan" ||
        action.id == "com.canonical.Myna.Config.set-up" ||
        (action.id == "org.freedesktop.policykit.exec" &&
         action.lookup("program") == "$PWD/myna-config")) {
        polkit.log("myna-shot asked " + action.id);
        return polkit.Result.$result;
    }
    return polkit.Result.NOT_HANDLED;
});
RULES
    # polkitd reloads rules on inotify: the sentinel above answers once it has.
    for _ in $(seq 100); do
        sudo pkcheck --action-id org.freedesktop.policykit.exec \
            --detail program /rules-loaded-$$ --process $$ >/dev/null 2>&1 && break
        sleep 0.05
    done
fi

if [ -n "$monitor" ]; then
    ( while :; do
        echo "=== $(date +%T)"
        pgrep -af "pkexec|myna-config --(apply|set-up)|snap (run|install|remove|set)" | cut -c1-200
        snap changes 2>&1 | tail -3
        sleep 2
      done > out/"$monitor"-monitor.log 2>&1 ) &
    monitor_pids=($!)
    # shellcheck disable=SC2024 # the log belongs to the user
    sudo journalctl -f -n 0 -o short-precise > out/"$monitor"-journal.log 2>&1 &
    monitor_pids+=($!)
fi

export MODE=$mode DISPLAY_MODE=$display
if [ -n "$lang" ]; then
    export LANG=$lang
    [ ! -d locale ] || export MYNA_CONFIG_LOCALEDIR=$PWD/locale
fi
if [ "$display" = real ]; then runner=(bash -s --); else runner=(xvfb-run -a -s "-screen 0 ${SHOT_SCREEN:-1100x800}x24" bash -s --); fi
"${runner[@]}" "$@" <<'INNER'
export GDK_BACKEND=x11 GSETTINGS_SCHEMA_DIR=$PWD/schemas
if [ "$DISPLAY_MODE" = xvfb ]; then
    # Under x11 GTK loads libim-ibus, which on newer GTK + ibus (no IBus
    # reachable from Xvfb) recurses until the stack overflows as soon as a
    # window with a text widget maps. Users on Wayland never load it.
    # WAYLAND_DISPLAY (Plasma) stays: only the windows go to Xvfb, and the
    # session's profile and `ibus start --type kde-wayland` look for it.
    export GTK_IM_MODULE=gtk-im-context-simple
    # Without a compositor GTK paints popover and dialog shadows opaque black.
    xcompmgr -n 2>/dev/null & comp=$!
fi
if [ -n "${MYNA_CATCH_CRITICAL:-}" ]; then
    command -v gdb >/dev/null || { echo "shot.sh: MYNA_CATCH_CRITICAL needs gdb" >&2; exit 2; }
    gdbout=out/gdb-$$.log
    G_DEBUG=fatal-criticals gdb -batch -ex "set pagination off" -ex run \
        -ex "thread apply all bt full 40" --args ./myna-config >"$gdbout" 2>>out/app.log &
    gdbpid=$!
    # The window belongs to the app, a child of gdb.
    for _ in $(seq 100); do pid=$(pgrep -P $gdbpid -x myna-config | head -1); [ -n "$pid" ] && break; sleep 0.1; done
    [ -n "$pid" ] || { echo "shot.sh: gdb did not start the app" >&2; cat "$gdbout" out/app.log >&2; exit 4; }
else
    ./myna-config >> out/app.log 2>&1 &
    pid=$!
fi
[ "$MODE" = cancel ] && { python3 cancel-agent.py $pid >> out/agent.log 2>&1 & agent=$!; }
[ "$MODE" = stall ] && { python3 cancel-agent.py --hold $pid >> out/agent.log 2>&1 & agent=$!; }
wid=$(timeout 30 xdotool search --sync --onlyvisible --pid $pid | head -1)
[ -n "$wid" ] || { echo "shot.sh: no window" >&2; cat out/app.log >&2; kill $pid; exit 4; }
# SHOT_KEEP_SIZE leaves the window the size and place the app and the window
# manager gave it.
if [ -z "${SHOT_KEEP_SIZE:-}" ]; then
    # 1100x800 with its shadow, but never past the screen's work area.
    read -r _ _ aw ah <<< "$(xprop -root _NET_WORKAREA 2>/dev/null | sed -n 's/.*= //p' | tr -d ',' | awk '{print $1, $2, $3, $4}')"
    read -r sw sh <<< "$(xdotool getdisplaygeometry)"
    aw=${aw:-$sw} ah=${ah:-$sh}
    shadow=$(xprop -id "$wid" _GTK_FRAME_EXTENTS 2>/dev/null | sed -n 's/.*= //p' | cut -d, -f1)
    shadow=${shadow:-0}
    w=$((aw + 2 * shadow)) h=$((ah + 2 * shadow))
    w=$((w < 1100 ? w : 1100)) h=$((h < 800 ? h : 800))
    # A window of the app's last run can still be on screen as it is found and
    # gone by the time it is moved (BadWindow): find the app's window again.
    for _ in 1 2 3; do
        xdotool windowmove "$wid" 0 0 windowsize "$wid" "$w" "$h" 2>/dev/null && break
        wid=$(timeout 30 xdotool search --sync --onlyvisible --pid $pid | head -1)
    done
    # The window has its size once the server says so (1 s at most, as the sleep was).
    for _ in $(seq 20); do
        xdotool getwindowgeometry "$wid" 2>/dev/null | grep -q "Geometry: ${w}x${h}" && break
        sleep 0.05
    done
else
    sleep 1
fi
OUT_DIR=$PWD/out APP_PID=$pid python3 shot-driver.py "$@"
rc=$?
if [ $rc != 0 ]; then
    # What the failing step left on screen, among its suite's checkpoints.
    suite=$(printf '%s\n' "$@" | sed -n 's|^shot:shots/\([^/]*\)/.*|\1|p' | head -1)
    mkdir -p "out/${suite:+shots/$suite}"
    import -window root "out/${suite:+shots/$suite/00-}failed.png"
    # What the app itself said while the step waited (a read that failed).
    grep -i "not read\|critical\|warning" out/app.log | tail -5 >&2
fi
kill $pid $comp ${agent:-} 2>/dev/null
# The app ends on SIGTERM; if a screen reader's AT-SPI exit keeps it past 10 s,
# it is killed, so the step ends and the daemon-side state is read as left.
for _ in $(seq 100); do kill -0 $pid 2>/dev/null || break; sleep 0.1; done
kill -9 $pid 2>/dev/null
wait $pid 2>/dev/null
if [ -n "${gdbpid:-}" ]; then
    wait $gdbpid 2>/dev/null
    # SIGTRAP is what a fatal critical raises; our own kill ends in SIGTERM.
    if grep -q "received signal SIG\(TRAP\|ABRT\|SEGV\)" "$gdbout"; then
        cp "$gdbout" "out/critical-backtrace-$(date +%s)-$$.txt"
        echo "shot.sh: SETTINGS TRAPPED ON A CRITICAL, see out/critical-backtrace-*.txt" >&2
        [ $rc != 0 ] || rc=5
    fi
    rm -f "$gdbout"
fi
exit $rc
INNER
