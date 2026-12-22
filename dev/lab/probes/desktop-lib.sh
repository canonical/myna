# shellcheck shell=bash
# Helpers for lab probes (dev/lab/check.sh), sourced from ~/lab in the VM:
# the fake daemon, an app, the window list, screenshots and a real pointer.
# LAB_DESKTOP is kde (Plasma Wayland) or xubuntu (Xfce X11).

export GSK_RENDERER=cairo
APP=mousepad
if [ "$LAB_DESKTOP" = kde ]; then
    APP=konsole
    # Xwayland's, for xdotool's screen size.
    export DISPLAY=:0 XAUTHORITY
    XAUTHORITY=$(find /run/user/"$(id -u)" -maxdepth 1 -name "xauth_*" | head -1)
fi

shot() {
    if [ "$LAB_DESKTOP" = kde ]; then spectacle -b -n -f -o "$PWD/out/$1.png" 2>/dev/null
    else import -window root "out/$1.png"; fi
}

# One line per window, top of the stack last: class x y w h, then whether
# it is kept above and whether it has focus.
wins() {
    if [ "$LAB_DESKTOP" = kde ]; then
        local t=w$RANDOM n
        cat > $t.js <<J
for (const w of workspace.stackingOrder) if (w.normalWindow || w.resourceClass.indexOf("aptions") >= 0) print("$t", w.resourceClass, Math.round(w.frameGeometry.x), Math.round(w.frameGeometry.y), Math.round(w.frameGeometry.width), Math.round(w.frameGeometry.height), "above="+w.keepAbove, "active="+w.active);
J
        n=$(gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.loadScript "$PWD/$t.js" $t | tr -dc 0-9)
        gdbus call --session -d org.kde.KWin -o /Scripting/Script"$n" -m org.kde.kwin.Script.run >/dev/null
        for _ in $(seq 20); do journalctl --user -b --no-pager -o cat | grep -q "$t " && break; sleep 0.1; done
        journalctl --user -b --no-pager -o cat | grep -o "$t .*" | cut -d' ' -f2- | sort -u --stable -k1,1
        gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.unloadScript $t >/dev/null
        rm -f $t.js
    else
        local a w c
        a=$(xdotool getactivewindow 2>/dev/null)
        for w in $(xprop -root _NET_CLIENT_LIST_STACKING | grep -o "0x[0-9a-f]*"); do
            c=$(xprop -id "$w" WM_CLASS | sed 's/.*= //;s/[",]//g' | cut -d' ' -f1)
            case $c in xfce4-panel|xfdesktop) continue ;; esac
            eval "$(xdotool getwindowgeometry --shell $((w)))"
            echo "$c $X $Y $WIDTH $HEIGHT state=$(xprop -id "$w" _NET_WM_STATE | sed 's/.*= //;s/_NET_WM_STATE_//g') active=$([ "$a" = $((w)) ] && echo true || echo false)"
        done
    fi
}

up() { for _ in $(seq 80); do wins | grep -qi "$1" && return 0; sleep 0.25; done; echo "no window: $1"; return 1; }
app_active() { wins | grep -i "$APP" | grep -q "active=true"; }
say() { gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Say "$1" "$2" >/dev/null; sleep 1; }

# The fake daemon in place of Myna's (a `bare` VM has none to stop).
fake_daemon() {
    python3 fake-daemon.py > out/daemon.log 2>&1 &
    for _ in $(seq 50); do
        gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Say && return 0
        sleep 0.1
    done
    cat out/daemon.log; return 1
}

# A real pointer: `m "move X Y" down up`.
pointer() {
    local sw sh
    # LAB_SCREEN="W H" says it where there is no X display to ask (GNOME).
    if [ -n "${LAB_SCREEN:-}" ]; then read -r sw sh <<< "$LAB_SCREEN"
    else read -r sw sh < <(DISPLAY=${DISPLAY:-:0} xdotool getdisplaygeometry) || { echo "no screen size"; return 1; }; fi
    rm -f m; mkfifo m
    # The log is the user's on purpose: the probe reads it.
    # shellcheck disable=SC2024
    sudo python3 pointer.py "$PWD/m" "$sw" "$sh" > out/pointer.log 2>&1 &
    for _ in $(seq 100); do grep -q ready out/pointer.log 2>/dev/null && return 0; sleep 0.1; done
    echo "no pointer:"; cat out/pointer.log; return 1
}
m() { for c in "$@"; do echo "$c" > m; sleep 0.12; done; }
click_app() { local x y; read -r _ x y _ < <(wins | grep -i "$APP"); m "move $((x + 40)) $((y + 80))" down up; sleep 0.8; }

# expect WHAT CMD...: PASS or FAIL WHAT; the probe ends with `verdict`.
FAILED=0
expect() {
    local what=$1; shift
    if "$@"; then echo "PASS $what"; else echo "FAIL $what"; FAILED=$((FAILED + 1)); fi
}
verdict() { [ "$FAILED" = 0 ] && echo "probe: all passed" || echo "probe: $FAILED failed"; return "$FAILED"; }

# The HUD to start: the pushed binary, and on noble a wrapper that runs it on
# the gnome-46-2404 content snap's libraries, as the snap does. Prints its path.
hud_binary() {
    # shellcheck disable=SC1091
    [ "$(. /etc/os-release && echo "$VERSION_ID")" = 24.04 ] || { echo "$PWD/myna-hud"; return; }
    local r=/snap/gnome-46-2404/current
    # A file `gnome-46-rev` beside the probe pins the runtime's revision.
    local rev=()
    [ ! -f gnome-46-rev ] || rev=(--revision="$(cat gnome-46-rev)")
    # shellcheck disable=SC2024 # the log is the user's
    [ -d "$r" ] || sudo -n snap install gnome-46-2404 "${rev[@]}" >out/snap-install.log 2>&1 || return 1
    cat > hud-noble.sh <<W
#!/bin/sh
if [ -n "\$LAB_RENDERER" ]; then export GSK_RENDERER=\$LAB_RENDERER; else unset GSK_RENDERER; fi
export GTK_DEBUG=renderer
export LD_LIBRARY_PATH=$PWD:$r/usr/lib/x86_64-linux-gnu
export XDG_DATA_DIRS=$r/usr/share:/usr/share
exec $PWD/myna-hud "\$@"
W
    chmod +x hud-noble.sh
    echo "$PWD/hud-noble.sh"
}
