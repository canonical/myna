# shellcheck shell=bash
# VM-side helpers for the fcitx5 suite, sourced after dictation-lib.sh.

# fcitx5 with pinyin beside the keyboard, as the session's input method: KWin
# runs it on Plasma; on GNOME the user autostarts it and it takes the place of
# GNOME's IBus daemon. In a scope, as an autostart entry is: fcitx5 restarts by
# leaving a child behind, which a service would take down with it.
fcitx5_start() {
    mkdir -p "$HOME/.config/fcitx5"
    cat > "$HOME/.config/fcitx5/profile" <<'PROFILE'
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=pinyin

[Groups/0/Items/0]
Name=keyboard-us
Layout=

[Groups/0/Items/1]
Name=pinyin
Layout=

[GroupOrder]
0=Default
PROFILE
    if plasma; then
        kwin_start_fcitx5
        return
    else
        # GNOME's own IBus is stopped first. Left running, fcitx5 kills it
        # and systemd restarts it at once: on a slow machine the restart
        # comes before fcitx5 has taken the name, a second IBus starts, the
        # Shell connects to it and loses it when fcitx5 kills it again, and
        # never connects to fcitx5 (no focus ever reaches it).
        systemctl --user stop org.freedesktop.IBus.session.GNOME.service
        wait_until 20 sh -c "! pgrep -u $USER -x ibus-daemon >/dev/null"
        setsid systemd-run --user --scope --collect --quiet /usr/bin/fcitx5 \
            >"$HOME/myna-shot/out/fcitx5.log" 2>&1 </dev/null &
    fi
    wait_until 30 fcitx5_serves
}

kwin_input_method() { # DESKTOP_FILE, or nothing for none
    kwriteconfig6 --file kwinrc --group Wayland --key InputMethod --notify "${1:-}"
    gdbus call --session --dest org.kde.KWin --object-path /KWin --method org.kde.KWin.reconfigure >/dev/null
}

# Asked of the bus, never of fcitx5: calling its name while it is starting has
# the bus start another, outside the session and with no display.
fcitx5_serves() {
    pgrep -u "$USER" -x fcitx5 >/dev/null && gdbus call --session --dest org.freedesktop.DBus \
        --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.fcitx.Fcitx5 | grep -q true
}
# fcitx5 has a focused input context: the desktop talks to it, not to the
# input method it replaced.
fcitx5_sees_focus() {
    gdbus call --session --dest org.fcitx.Fcitx5 --object-path /controller \
        --method org.fcitx.Fcitx.Controller1.DebugInfo | grep -q 'focus:1'
}
fcitx5_pid() { pgrep -u "$USER" -x fcitx5 | head -n 1; }
fcitx5_has_addon() { grep -q /fcitx5/libmyna.so "/proc/$(fcitx5_pid)/maps"; }

# KWin now and then misses one of two changes this close together (5 of some
# 190 on 26.10) and then runs no input method, or still the old one. No person
# makes them: this stands in for a login, so it is asked again.
kwin_restart_fcitx5() {
    local was gone
    for _ in 1 2 3; do
        was=$(fcitx5_pid)
        kwin_input_method
        gone=no
        wait_until 10 sh -c "! kill -0 $was 2>/dev/null" && gone=yes
        kwin_input_method /usr/share/applications/org.fcitx.Fcitx5.desktop
        [ $gone = yes ] && wait_until 6 fcitx5_serves && return
    done
    return 1
}

# KWin misses the switch on now and then too (see above): asked again from
# off, as a person would, until it has started fcitx5.
kwin_start_fcitx5() {
    for _ in 1 2 3; do
        kwin_input_method /usr/share/applications/org.fcitx.Fcitx5.desktop
        wait_until 10 fcitx5_serves && return
        kwin_input_method
        sleep 1
    done
    return 1
}

# The call Myna Settings makes (platform/host.rs): fcitx5 replaces itself. The
# one KWin runs ignores it, so KWin starts another, as a login does.
fcitx5_restart() {
    if plasma; then
        kwin_restart_fcitx5
        return
    fi
    gdbus call --session --dest=org.fcitx.Fcitx5 --object-path=/controller \
        --method=org.fcitx.Fcitx.Controller1.Restart >/dev/null && wait_until 20 fcitx5_serves
}

# The newest word the daemon has on the addon is that it is connected.
fcitx5_connected() {
    journalctl --user -u snap.myna.myna.service --no-pager -o cat \
        | grep -E 'fcitx5 addon (connected|disconnected)' | tail -n 1 | grep -q 'addon connected'
}

# The plain field, empty and focused anew, as fcitx5 sees it. A desktop that
# has just moved to another fcitx5 tells it of the next focus change only.
field_fresh() {
    field_clear
    wait_until 40 field_refocused || { fcitx5_focus_evidence; return 1; }
}
# What fcitx5 and the field app looked like when fcitx5 never saw the focus,
# kept in out/ for the artifacts: who started when, which input method the
# app was told to use, and what fcitx5 reports.
fcitx5_focus_evidence() {
    local out=$HOME/myna-shot/out/fcitx5-focus.txt app
    {
        date
        echo "== fcitx5 debug info"
        gdbus call --session --dest org.fcitx.Fcitx5 --object-path /controller \
            --method org.fcitx.Fcitx.Controller1.DebugInfo 2>&1 | head -c 3000
        echo "== processes"
        ps -o pid,lstart,args -p "$(pgrep -d, -u "$USER" -f 'fcitx5|field-app|ibus-daemon')" | cut -c1-160
        app=$(pgrep -u "$USER" -f '[f]ield-app.py' | head -n 1)
        echo "== field app environment (pid ${app:-none})"
        [ -z "$app" ] || tr '\0' '\n' < "/proc/$app/environ" | grep -E "IM_MODULE|XMODIFIERS|WAYLAND|DISPLAY"
        echo "== session environment"
        systemctl --user show-environment | grep -E "IM_MODULE|XMODIFIERS"
        echo "== fcitx5 journal"
        journalctl --user --no-pager -n 40 -o short-precise 2>/dev/null | grep -i "fcitx\|ibus" | cut -c1-200 | tail -n 25
    } > "$out" 2>&1
}
field_refocused() { field_focus other && field_focus plain && sleep 0.3 && fcitx5_sees_focus; }

fcitx5_engine_is() { [ "$(fcitx5-remote -n)" = "$1" ]; }
fcitx5_pinyin_on() { fcitx5-remote -o; wait_until 5 fcitx5_engine_is pinyin; }

# fcitx5 gone and GNOME's own IBus daemon back.
fcitx5_quit() {
    fcitx5-remote -e
    wait_until 10 sh -c '! pgrep -x fcitx5 >/dev/null' || return 1
    systemctl --user restart org.freedesktop.IBus.session.GNOME.service
    wait_until 20 pgrep -u "$USER" -x ibus-daemon
}
