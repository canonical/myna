# shellcheck shell=bash
# VM-side helpers for the dictation suite. Source inside the VM, as the
# autologin user: `. myna-shot/dictation-lib.sh`. run-suite.sh pushes it.

DAEMON=com.canonical.Myna.Dictation
DAEMON_PATH=/com/canonical/Myna/Dictation
FIELD=com.canonical.Myna.E2eField
FIELD_PATH=/com/canonical/Myna/E2eField
FIELD_STATE=$HOME/myna-shot/out/field.json
MIC_SINK=myna-e2e-speaker
# The daemon's unit: the snap's, or the installed one (the native lane writes
# myna-shot/unit).
MYNA_UNIT=$(cat "$HOME/myna-shot/unit" 2>/dev/null || echo snap.myna.myna.service)

# Take the graphical session's own environment (display server, input method
# modules), as a desktop launch hands it to an application. `lxc exec` shells
# carry none of it.
session_env() {
    local line
    while IFS= read -r line; do
        case $line in
            WAYLAND_DISPLAY=*|DISPLAY=*|XAUTHORITY=*|XDG_CURRENT_DESKTOP=*|XDG_SESSION_TYPE=*|\
GTK_IM_MODULE=*|QT_IM_MODULE=*|XMODIFIERS=*|XDG_DATA_DIRS=*)
                export "${line?}" ;;
        esac
    done < <(systemctl --user show-environment)
}

# wait_until SECONDS COMMAND...: poll until the command succeeds. Every wait
# is bounded; on timeout the caller's assertion fails.
wait_until() {
    local deadline=$((SECONDS + $1)); shift
    until "$@"; do
        [ $SECONDS -lt $deadline ] || return 1
        sleep 0.2
    done
}

# Orca listens for keys: from Orca 47 it names itself on the session bus once
# it does (org.gnome.Orca.Service, and Orca1 from Orca 51); 46 does not, so
# it gets a pause. A loaded VM can take long for that, and keys pressed
# before are never spoken.
orca_ready() {
    local major
    session_env
    major=$(orca --version 2>/dev/null | grep -o '[0-9][0-9]*' | head -1)
    if [ "${major:-0}" -lt 47 ]; then
        sleep 5
        return 0
    fi
    wait_until 120 bash -c 'busctl --user list --no-legend | grep -Eq "^org[.]gnome[.]Orca[0-9]*[.]Service "'
}

# Orca writes its debug log through a buffer that is flushed at exit, and
# opened on a terminal Python writes it line by line. So the log goes to a
# pty, and orca_log_pty copies what arrives into FILE as it does, until the
# stop file appears (orca_quit makes it, once Orca is gone and has said its
# last). Prints the pty's path.
orca_log_pty() { # FILE
    local info=$1.pty
    rm -f -- "$info" "$1.stop"
    setsid python3 -c '
import os, pty, select, sys, tty
out, info = sys.argv[1:3]
master, slave = pty.openpty()  # the slave stays open: Orca comes and goes
tty.setraw(slave)
with open(info, "w") as f:
    f.write(os.ttyname(slave) + "\n")
with open(out, "wb", buffering=0) as log:
    while True:
        ready, _, _ = select.select([master], [], [], 0.2)
        if ready:
            log.write(os.read(master, 65536))
        elif os.path.exists(out + ".stop"):
            break
' "$1" "$info" >/dev/null 2>&1 </dev/null &
    wait_until 5 test -s "$info" && cat "$info"
}

# The keys Orca echoes before it says what they brought.
ORCA_ECHO="(tab|shift tab|return|escape|up|down|left|right|space|page up|page down|home|end|backspace)"
# orca_speech_state LOG: "echoes spoken": how many key echoes Orca has said,
# and how many other utterances since the last of them.
orca_speech_state() {
    grep -a "SPEECH OUTPUT" "$1" | awk -v e="SPEECH OUTPUT: '$ORCA_ECHO' *\$" \
        '$0 ~ e { n++; s = 0; next } { s++ } END { print n + 0, s + 0 }'
}

# Wait for Orca to have said what the last key brought: its echo of the key
# (the previous call's count of them has grown), then what the key did, which
# on a busy VM comes after Orca has waited on the app's accessibility for a
# second with no CPU use, and then 400 ms with nothing more. A key that
# brings no words ends 3 s after its echo; nothing is pressed before the
# words that the key before it set off.
orca_quiet() {
    local log=$HOME/myna-shot/out/orca.log state=$HOME/myna-shot/out/orca-quiet.n
    local seen=0 echoes spoken last=0 start changed reacted=0 echoed=0
    [ ! -s "$state" ] || seen=$(cat "$state")
    # EPOCHREALTIME, not date +%s%3N: the latter was seen jumping by 0.8 s.
    now() { local t=${EPOCHREALTIME/./}; echo $((t / 1000)); }
    start=$(now) changed=$start
    while :; do
        read -r echoes spoken < <(orca_speech_state "$log")
        if [ "$echoed" = 0 ] && [ "$echoes" -gt "$seen" ]; then
            echoed=1 start=$(now) changed=$start last=$spoken
        fi
        if [ "$echoed" = 1 ]; then
            if [ "$spoken" -gt "$last" ]; then
                last=$spoken reacted=1 changed=$(now)
            fi
            if [ "$reacted" = 1 ] && [ $(($(now) - changed)) -ge 400 ]; then break; fi
            if [ "$reacted" = 0 ] && [ $(($(now) - start)) -ge 3000 ]; then break; fi
            [ $(($(now) - changed)) -lt 30000 ] || break
        elif [ $(($(now) - start)) -ge 3000 ]; then
            break  # the key had no echo: nothing to wait for
        fi
        sleep 0.05
    done
    echo "$echoes" > "$state"
}

# Quit Orca without waiting on it: Orca 46 can stop answering its own --quit.
# Past the timeout it is killed by name.
orca_gone() { ! pgrep -u "$(id -u)" -x orca >/dev/null; }
orca_quit() {
    timeout -k 2 10 orca --quit >/dev/null 2>&1
    # Orca 46 writes its debug log on the way out, which takes longer than
    # the client waits; killing it before then loses what it said.
    if ! wait_until 40 orca_gone; then
        echo "orca_quit: Orca ignored --quit, killing it" >&2
        pkill -u "$(id -u)" -x orca
        wait_until 5 orca_gone || return 1
    fi
    orca_log_stop
}
# Let the copier take the last of what Orca wrote to the pty and end.
orca_log_stop() {
    local log=$HOME/myna-shot/out/orca.log
    [ -e "$log.pty" ] || return 0
    sleep 0.5
    touch "$log.stop"
    wait_until 5 orca_log_gone
}
orca_log_gone() { ! pgrep -u "$(id -u)" -f '[p]ty.openpty' >/dev/null; }

# Start Orca with its debug log, alone. Another Orca in the session (one the
# desktop started when the screen reader setting turned on) makes ours exit
# with "Another screen reader process is already running" and the log of the
# one that stays is not ours: so a running one is quit first, and a start
# that finds one anyway is tried again.
orca_start() {
    local out=$HOME/myna-shot/out try pty
    session_env
    mkdir -p "$out"
    for try in 1 2 3; do
        if pgrep -u "$(id -u)" -x orca >/dev/null; then
            orca_quit || pkill -u "$(id -u)" -9 -x orca
        fi
        rm -f -- "$out/orca.log" "$out/orca-quiet.n"
        pty=$(orca_log_pty "$out/orca.log") || return 1
        (setsid orca --replace --debug --debug-file="$pty" >"$out/orca.out" 2>&1 </dev/null &)
        sleep 6
        {
            echo "== try $try $(date +%T)"
            pgrep -u "$(id -u)" -ax orca
            cat "$out/orca.out"
        } >> "$out/orca-start.txt" 2>&1
        if ! grep -q "already running" "$out/orca.out" && pgrep -u "$(id -u)" -x orca >/dev/null; then
            return 0
        fi
        echo "orca_start: try $try did not hold the session" >&2
    done
    return 1
}

dictation_prop() {
    gdbus call --session --dest $DAEMON --object-path $DAEMON_PATH \
        --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"
}
dictation_state_is() { [ "$(dictation_prop State)" = "$1" ]; }
# The captured level: non-zero only if the virtual microphone's audio arrives.
dictation_hears_audio() { awk -v p="$(dictation_prop AudioPeak)" 'BEGIN { exit !(p > 0.01) }'; }
dictation_toggle() {
    gdbus call --session --dest $DAEMON --object-path $DAEMON_PATH \
        --method $DAEMON.Toggle >/dev/null
}
# Toggles that read the state first: start only from idle, stop only while
# recording, so a dictation the daemon ended by itself fails its own case
# and not every later one.
dictation_start() { dictation_state_is idle && dictation_toggle && wait_until "${1:-10}" dictation_state_is recording; }
dictation_stop() { dictation_state_is recording && dictation_toggle; }
# dictation_await_recording SECONDS [HOOK]: the press just made reaches
# recording within SECONDS. A model loading cold takes 15 to 20 s on a CI
# guest, with capture running beside it; a graph cycle the capture thread
# misses in that window ends the dictation (finalizing, then error) before
# the backend is ready, so the state never reads recording. The load goes on
# without the session, so one more press, once the daemon is idle, finds the
# model resident. That press runs HOOK first (a case's watchers) and is
# logged to out/press-retries.log; a dictation still loading at the deadline,
# or ended a second time, fails.
dictation_await_recording() {
    local deadline=$((SECONDS + $1)) hook=${2:-:} state
    while :; do
        state=$(dictation_prop State)
        case $state in
            recording) return 0 ;;
            finalizing|error|notice) break ;;
        esac
        [ $SECONDS -lt "$deadline" ] || return 1
        sleep 0.2
    done
    echo "$(date -u +%T) ended before recording ($state: $(dictation_prop LastError)); pressed again" \
        >> "$HOME/myna-shot/out/press-retries.log"
    wait_until 60 dictation_state_is idle || return 1
    eval "$hook"
    dictation_toggle && wait_until "$1" dictation_state_is recording
}
# dictation_idle SECONDS: idle within SECONDS. A dictation still recording
# is stopped, and that fails, so the next case starts from idle.
dictation_idle() {
    wait_until "$1" dictation_state_is idle && return 0
    dictation_state_is recording && dictation_toggle
    wait_until "$1" dictation_state_is idle
    return 1
}

# A virtual keyboard on the real seat (uinput-keys.py, as root): chords go
# through the compositor like a person's, so shortcuts and focus behave.
KEYS_FIFO=$HOME/myna-shot/keys.fifo
keys_start() {
    rm -f "$KEYS_FIFO" "$HOME/myna-shot/out/uinput.log"
    mkfifo "$KEYS_FIFO"
    # shellcheck disable=SC2024 # the log belongs to the user
    sudo setsid python3 "$HOME/myna-shot/uinput-keys.py" "$KEYS_FIFO" \
        >"$HOME/myna-shot/out/uinput.log" 2>&1 </dev/null &
    wait_until 20 grep -qx ready "$HOME/myna-shot/out/uinput.log" && overview_leave
}
# overview_leave: GNOME starts a session in the Activities Overview (noble's
# shell reports OverviewActive true on a fresh login), where a new window is
# not focused and a typed path goes to the Overview's search. Leaves it, and
# does nothing where the Overview is not showing, so keys_start and field_focus
# can say it every time and no suite needs a keystroke of its own for it.
overview_leave() {
    session_env
    [[ ${XDG_CURRENT_DESKTOP:-} == *GNOME* ]] || return 0
    local shell=(gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell)
    "${shell[@]}" --method org.freedesktop.DBus.Properties.Get org.gnome.Shell OverviewActive 2>/dev/null \
        | grep -q true || return 0
    "${shell[@]}" --method org.freedesktop.DBus.Properties.Set org.gnome.Shell OverviewActive '<false>' >/dev/null
    wait_until 10 overview_gone
}
overview_gone() {
    gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
        --method org.freedesktop.DBus.Properties.Get org.gnome.Shell OverviewActive | grep -q false
}
# shellcheck disable=SC2016 # expands in the inner shell
key() {
    timeout 5 sh -c 'echo "$1" > "$2"' sh "$1" "$KEYS_FIFO" && return
    local rc=$?
    # 124: nothing read it within 5 s; 141: the reader went away mid-write.
    echo "key $1: rc $rc, keyboard: $(pgrep -fa '[u]input-keys.py' || echo gone)" >&2
    return $rc
}

field_filled() { [ -n "$(field_get "$1")" ]; }
# paste_chord: ctrl+v into the focused, cleared plain field. KWin with IBus
# now and then hands the field a bare "v" and no paste (the first key after a
# focus change loses its modifiers, as press_keys in triggers.sh sees for
# the shortcuts). That signature alone, the field gaining just a "v", takes
# the "v" back and pastes once more; the retry is logged.
paste_chord() {
    key ctrl+v || return 1
    wait_until 5 field_filled plain
    [ "$(field_get plain)" = v ] || return 0
    echo "$(date -u +%T) the paste reached the field as a bare v; pressed again" \
        >> "$HOME/myna-shot/out/press-retries.log"
    field_clear && field_focus other && field_focus plain && key ctrl+v
}

# Type TEXT (letters, digits, "/", "." and "-") on the virtual
# keyboard, as a person types a path into a file chooser.
keys_type() {
    local i c
    for ((i = 0; i < ${#1}; i++)); do
        c=${1:i:1}
        case $c in
            /) c='slash' ;;
            .) c='dot' ;;
            -) c='minus' ;;
            [A-Z]) c=shift+${c,,} ;;
        esac
        key "$c" || return 1
        sleep 0.05
    done
}

# KWin's active window is the portal's file dialog.
chooser_active() { kwin_windows | awk '$2 ~ /portal/ && $3 == 1 { found = 1 } END { exit !found }'; }

# The portal's file chooser is on screen: KWin's active window on Plasma,
# elsewhere an AT-SPI window of the portal (Xfce's GTK chooser is a "file
# chooser" of xdg-desktop-portal-gtk, GNOME's a Nautilus frame). A moment is
# left for it to take the keyboard.
chooser_up() {
    session_env
    if [ "${XDG_CURRENT_DESKTOP:-}" = KDE ]; then
        chooser_active
    else
        python3 -I - <<'PY' 2>/dev/null || return 1
import importlib
import sys

import gi

gi.require_version("Atspi", "2.0")
Atspi = importlib.import_module("gi.repository.Atspi")
desktop = Atspi.get_desktop(0)
for i in range(desktop.get_child_count()):
    app = desktop.get_child_at_index(i)
    name = (app.get_name() if app else "") or ""
    if not (name.startswith("xdg-desktop-portal") or name == "org.gnome.Nautilus"):
        continue
    for j in range(app.get_child_count()):
        w = app.get_child_at_index(j)
        if w is not None and w.get_state_set().contains(Atspi.StateType.SHOWING):
            sys.exit(0)
sys.exit(1)
PY
    fi && sleep 0.5
}

# In the desktop's file chooser for saving: put the file NAME in folder DIR.
# Noble's chooser has the name field focused with a suggested name selected,
# and takes the whole path there, as does Xfce's (GTK 3's); a later one opens
# DIR through the location bar and then takes the name. Enter then saves it.
chooser_save() {
    # Plasma's dialog takes a whole path in its name field, and can take
    # seconds to show: keys typed before it open KRunner.
    session_env
    if [ "${XDG_CURRENT_DESKTOP:-}" = KDE ]; then
        wait_until 30 chooser_active || return 1
        sleep 1
    fi
    # shellcheck disable=SC1091 # the VM's
    if [[ ${XDG_CURRENT_DESKTOP:-} = *@(KDE|XFCE)* ]] || [ "$(. /etc/os-release && echo "$VERSION_ID")" = 24.04 ]; then
        key ctrl+a && keys_type "$1/$2"
        return
    fi
    key ctrl+l && keys_type "$1/" && key enter && sleep 2 || return 1
    key tab && key tab && sleep 0.5 && key enter && sleep 0.5 || return 1
    key ctrl+a && keys_type "$2"
}

# In the desktop's file chooser for opening: type the path of the file FILE in
# the location bar. chooser_open_confirm then accepts it, so a suite can look
# at the typed path between the two.
chooser_open_type() { key ctrl+l && keys_type "$1"; }

# GNOME's and Plasma's open chooser may only select on the first Enter, so they
# get a second. Xfce's (GTK 3) opens the file on the first, and a second would
# press a button of the page it returns to.
chooser_open_confirm() {
    session_env
    key enter || return 1
    [[ ${XDG_CURRENT_DESKTOP:-} = *XFCE* ]] && return
    sleep 1
    key enter
}

# Bind CHORD (e.g. "<Super>j") to the daemon's Toggle in the desktop's own
# shortcut store, the way a user's custom shortcut is.
bind_toggle_key() {
    local cmd="gdbus call --session --dest $DAEMON --object-path $DAEMON_PATH --method $DAEMON.Toggle"
    case ${XDG_CURRENT_DESKTOP:-} in
        *GNOME*)
            local base=org.gnome.settings-daemon.plugins.media-keys
            local path=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/e2e/
            gsettings set "$base.custom-keybinding:$path" name 'Myna e2e'
            gsettings set "$base.custom-keybinding:$path" command "$cmd"
            gsettings set "$base.custom-keybinding:$path" binding "$1"
            gsettings set $base custom-keybindings "['$path']" ;;
        *XFCE*)
            xfconf-query -c xfce4-keyboard-shortcuts -n -t string -p "/commands/custom/$1" -s "$cmd" ;;
        *KDE*)
            # A command shortcut, as Plasma's Shortcuts settings make one:
            # kglobalaccel finds the entry through KSycoca (up to 1.5 s),
            # and only the `_launch` its entry gives it is grabbed. Keys are
            # Qt's, four to a sequence (fewer abort KWin).
            local key entry=myna-e2e-toggle.desktop dir=$HOME/.local/share/applications
            case $1 in '<Super>j') key=$((0x10000000 + 0x4a)) ;; *) echo "bind_toggle_key: no Qt key for $1" >&2; return 1 ;; esac
            mkdir -p "$dir"
            printf '[Desktop Entry]\nType=Application\nName=Myna e2e\nExec=%s\nNoDisplay=true\nX-KDE-GlobalAccel-CommandShortcut=true\n' \
                "$cmd" > "$dir/$entry"
            wait_until 10 kglobalaccel_registers "$entry"
            kglobalaccel unregister "$entry" '' >/dev/null
            kglobalaccel setForeignShortcutKeys "['$entry', '_launch', '', '']" "[([$key, 0, 0, 0],)]" >/dev/null ;;
        *) echo "bind_toggle_key: unknown desktop ${XDG_CURRENT_DESKTOP:-}" >&2; return 1 ;;
    esac
}

kglobalaccel() { # METHOD ARGS...
    local method=$1; shift
    gdbus call --session --dest org.kde.kglobalaccel --object-path /kglobalaccel \
        --method "org.kde.KGlobalAccel.$method" "$@"
}
kglobalaccel_registers() {
    kglobalaccel doRegister "['$1', '', 'Myna e2e', '']" >/dev/null && kglobalaccel getComponent "$1" >/dev/null
}

# The daemon's journal from a mark on: `journal_mark`, then `journal_count RE`.
JOURNAL_MARK=$HOME/myna-shot/journal.mark
journal_mark() { date +%s.%N > "$JOURNAL_MARK"; }
journal_count() {
    journalctl --user -u "$MYNA_UNIT" --no-pager --since "@$(cat "$JOURNAL_MARK")" \
        | grep -c -- "$1"
}
# held_poke_gap_ms SINCE_EPOCH: the longest gap, in ms, between two toggle
# pokes the daemon logged since then (needs the debug tier). A held key's
# repeats come 30 to 50 ms apart after a first one at about 500 ms; a gap past
# the daemon's 800 ms repeat quiet period is read as a second press, so a
# guest that starved a hold's repeat stream stops the dictation it started.
held_poke_gap_ms() {
    journalctl --user -u "$MYNA_UNIT" --no-pager --since "@$1" -o cat \
        | sed -n 's/.*trigger: poke, Some(\([0-9.]*\)\(m\?s\)) after.*/\1 \2/p' \
        | awk '{ v = ($2 == "s") ? $1 * 1000 : $1; if (v > m) m = v } END { printf "%d\n", m }'
}
# Restart the session's ibus-daemon and wait for it to serve again, so the
# next activation is its first: it has not read the engine's properties yet.
# The daemon re-executes itself, keeping its PID; its address (a new guid)
# is what changes.
ibus_restart() {
    local before
    # The bus address file is named after the display (ibus 1.5.34 names it
    # for WAYLAND_DISPLAY), so the CLI needs the session's environment.
    session_env
    before=$(ibus address)
    ibus restart >/dev/null 2>&1
    wait_until 20 sh -c "[ \"\$(ibus address)\" != '$before' ] && ibus engine >/dev/null" && return 0
    ibus_restart_evidence "$before"
    return 1
}
# What a restart that never came back leaves: whether the daemon ran at all
# (twice a GNOME session's IBus service ended and never started again, with
# no engine involved), the unit's last result, and the CLI's own answer.
ibus_restart_evidence() {
    local unit=org.freedesktop.IBus.session.GNOME.service
    {
        echo "address before: $1; now: $(ibus address 2>&1)"
        echo "ibus engine: $(ibus engine 2>&1)"
        pgrep -u "$(id -u)" -ax 'ibus-daemon|ibus-engine.*' || echo "no ibus process"
        systemctl --user show -p ActiveState,SubState,Result,ExecMainStatus,NRestarts "$unit" 2>&1
        journalctl --user --no-pager -o short-precise -n 40 -u "$unit" 2>&1
        ls -la "$HOME/.config/ibus/bus" 2>&1
    } > "$HOME/myna-shot/out/ibus-restart.txt" 2>&1
}

# The virtual microphone's node id. On PipeWire 1.6 wpctl files a loopback's
# source under Filters, which the session manager never picks as the default.
mic_node_id() { pw-dump | jq -er '.[] | select(.info.props["node.name"] == "myna-e2e-mic") | .id'; }
# Make it the default source ourselves (waiting for the node to exist).
mic_make_default() {
    wait_until 20 mic_node_id && wpctl set-default "$(mic_node_id)"
}

default_source_is() { wpctl inspect @DEFAULT_AUDIO_SOURCE@ | grep -q "node.name = \"$1\""; }

# Plasma (KWin) rather than an X11 desktop: the window checks below differ.
plasma() { [[ ${XDG_CURRENT_DESKTOP:-} == *KDE* ]]; }

# A KWin script: the compositor's own view of its windows, which Wayland
# gives no client. Its print()s land in the user journal, its name last.
kwin_script() {
    local name=myna-e2e-$$-$RANDOM js since kwin=(--session --dest org.kde.KWin --object-path /Scripting)
    js=$(mktemp --suffix=.js)
    printf '%s\nprint("%s");\n' "$1" "$name" > "$js"
    since=$(date +%s.%N)
    # shellcheck disable=SC2016 # expands in the inner shell
    gdbus call "${kwin[@]}" --method org.kde.kwin.Scripting.loadScript "$js" "$name" >/dev/null \
        && gdbus call "${kwin[@]}" --method org.kde.kwin.Scripting.start >/dev/null \
        && wait_until 5 sh -c 'journalctl --user --since "@$1" -o cat | grep -qx "js: $2"' sh "$since" "$name"
    gdbus call "${kwin[@]}" --method org.kde.kwin.Scripting.unloadScript "$name" >/dev/null
    rm -f "$js"
    journalctl --user --since "@$since" -o cat | sed -n "/^js: $name\$/d; s/^js: //p"
}
# The work area (`workarea X Y W H`), then every window KWin shows:
# ID CLASS ACTIVE WANTS_INPUT LAYER X Y W H (layer 9 is the overlay).
kwin_windows() {
    kwin_script 'const a = workspace.clientArea(KWin.MaximizeArea, workspace.activeScreen, workspace.currentDesktop);
print(["workarea", a.x, a.y, a.width, a.height].join(" "));
for (const w of workspace.windowList()) {
    const g = w.frameGeometry;
    print([w.internalId, w.resourceClass || "-", w === workspace.activeWindow ? 1 : 0,
           w.wantsInput ? 1 : 0, w.layer, g.x, g.y, g.width, g.height].join(" "));
}'
}

# keys_report SINCE: for a shortcut that did not reach the daemon, where the
# keys went: the daemon's state, what the field holds (a chord that lost its
# modifiers types its letter), the launches of the binding since SINCE (epoch
# seconds) and, on Plasma, the window that had the focus. Lines start
# "note: ", which inconclusive.py reads as context, not failure.
keys_report() {
    echo "note: daemon state $(dictation_prop State), field $(cat "$FIELD_STATE" 2>/dev/null)"
    echo "note: launches since the press: $(journalctl --user --since "@$1" --no-pager -o cat 2>/dev/null \
        | grep -cE 'Started app-com\.canonical\.Myna\.Toggle'), daemon: $(journalctl --user -u "$MYNA_UNIT" \
        --since "@$1" --no-pager -o cat 2>/dev/null | grep -E 'ctrl: ' | tail -n 3 | tr '\n' '|')"
    if plasma; then
        session_env
        echo "note: windows (id class active wants-input layer geometry): $(kwin_windows 2>/dev/null | tr '\n' '|')"
        CHECKPOINT_SUITE=${CHECKPOINT_SUITE:-keys-lost} checkpoint "keys-lost-$1" || true
    fi
}

# The HUD, hosted the way the myna-config deb's autostart entry hosts it on
# Xfce and Plasma: the supervisor starts myna.hud while the daemon owns its
# bus name. (GNOME's shell extension does this there; the VM has no extension.)
hud_host_start() {
    mkdir -p "$HOME/myna-shot/out"
    session_env
    setsid "$HOME/myna-shot/myna-hud-host" >"$HOME/myna-shot/out/hud-host.log" 2>&1 </dev/null &
    wait_until 30 pgrep -u "$USER" -x myna-hud
}
# The HUD runs as KIND's host (`myna-hud --host KIND`).
hud_host_kind_is() { pgrep -u "$USER" -ax myna-hud | grep -q -- "--host $1\$"; }
# Log out of the desktop session; the host must see it end and stop.
session_logout() {
    if plasma; then
        gdbus call --session --dest org.kde.Shutdown --object-path /Shutdown --method org.kde.Shutdown.logout >/dev/null
    else
        xfce4-session-logout --logout --fast
    fi
}
pill_gone() { ! pill_shows; }
hud_host_ended() { ! pgrep -u "$USER" -x myna-hud-host && ! pgrep -u "$USER" -x myna-hud; }
# The pill is a mapped window only while the HUD has something to say.
pill_shows() {
    if plasma; then
        kwin_windows | awk '$2 == "myna-hud" { found = 1 } END { exit !found }'
    else
        x11 xdotool search --onlyvisible --name '^myna-hud$' >/dev/null
    fi
}

# The HUD is a client of the daemon once it has said so (RegisterClient):
# until then the daemon answers a dictation with a notification toast instead
# of the pill. Read from the daemon's own D-Bus reply (tools/hud-clients.py).
hud_registered() { [ "$(python3 -I "$HOME/myna-shot/hud-clients.py" 2>/dev/null)" -ge 1 ] 2>/dev/null; }

# The cue streams the daemon opened (client/myna-audio/src/playback.rs): a
# pw-mon capture from `cue_watch_start` on, `cue_mark` to start counting at
# now, `cues_since_mark` for the myna-cue nodes added since.
CUE_LOG=$HOME/myna-shot/out/pw-mon.log
cue_watch_start() {
    mkdir -p "$HOME/myna-shot/out"
    : > "$CUE_LOG"
    session_env
    setsid pw-mon >"$CUE_LOG" 2>&1 </dev/null &
    sleep 1
}
cue_mark() { wc -c < "$CUE_LOG" > "$HOME/myna-shot/cue.mark"; }
cues_since_mark() { python3 -I "$HOME/myna-shot/cue-streams.py" "$CUE_LOG" "$(cat "$HOME/myna-shot/cue.mark")"; }
# One press and one stop, as a person does them, into the field app: a press
# while another window has the focus is refused (no text field focused).
dictate_once() {
    field_focus plain && dictation_toggle && wait_until 20 dictation_state_is recording \
        && dictation_toggle && wait_until 60 dictation_state_is idle
}

# The daemon's State property as it changed, from `state_watch_start` on:
# `state_mark`, then `state_entered NAME` counts how often it became NAME.
STATE_LOG=$HOME/myna-shot/out/state.log
state_watch_start() {
    mkdir -p "$HOME/myna-shot/out"
    : > "$STATE_LOG"
    session_env
    setsid dbus-monitor --session "type='signal',sender='$DAEMON',path='$DAEMON_PATH',member='PropertiesChanged'" \
        >"$STATE_LOG" 2>&1 </dev/null &
    sleep 1
}
state_mark() { wc -c < "$STATE_LOG" > "$HOME/myna-shot/state.mark"; }
state_entered() {
    tail -c +$(($(cat "$HOME/myna-shot/state.mark") + 1)) "$STATE_LOG" \
        | awk -v want="$1" '/string "State"$/ { s = 1; next }
            s && /variant/ { if ($0 ~ "string \"" want "\"$") n++; s = 0 }
            END { print n + 0 }'
}

# Every Notify call from now on lands in out/notify.log (dbus-monitor), after
# a positive control proves the monitor sees one.
NOTIFY_LOG=$HOME/myna-shot/out/notify.log
notify_control() {
    gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify e2e-control 0 '' control '' '[]' '{}' 1000 >/dev/null 2>&1
    sleep 0.3
    grep -q e2e-control "$NOTIFY_LOG"
}
notify_watch_start() {
    mkdir -p "$HOME/myna-shot/out"
    : > "$NOTIFY_LOG"
    session_env
    setsid dbus-monitor --session "interface='org.freedesktop.Notifications',member='Notify'" \
        >"$NOTIFY_LOG" 2>&1 </dev/null &
    wait_until 30 notify_control
}
# Myna toasted nothing (the daemon falls back to notifications while no HUD
# is registered).
myna_toasts() { grep -c 'string "Myna"'; }
no_myna_toast() { [ "$(myna_toasts < "$NOTIFY_LOG")" = 0 ]; }
# The same, for what was sent after `notify_mark` (the watch keeps appending).
notify_mark() { wc -c < "$NOTIFY_LOG" > "$HOME/myna-shot/notify.mark"; }
no_myna_toast_since_mark() {
    [ "$(tail -c +$(($(cat "$HOME/myna-shot/notify.mark") + 1)) "$NOTIFY_LOG" | myna_toasts)" = 0 ]
}

# Restart the daemon the way the service manager does, and return once the
# new one owns its bus name.
daemon_restart() {
    systemctl --user restart "$MYNA_UNIT"
    wait_until 30 dictation_state_is idle
}
daemon_pid() { systemctl --user show -p MainPID --value "$MYNA_UNIT"; }
daemon_pid_moved() { local p; p=$(daemon_pid); [ -n "$p" ] && [ "$p" != 0 ] && [ "$p" != "$1" ]; }
# daemon_replaced OLD_PID: a disconnected model makes the daemon exit 3-8 s
# later (lost.rs) and systemd start a new one; wait for that one to be idle.
daemon_replaced() { wait_until 30 daemon_pid_moved "$1" && wait_until 30 dictation_state_is idle; }
# heard_report SINCE: for a dictation that typed nothing, whether the model
# heard nothing or the text was lost on the way to the field: the record's
# entries since SINCE (epoch seconds) and the finals the daemon took.
heard_report() {
    local history=$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl entries
    entries=$(jq -c --argjson t "$1" 'select(.time >= $t) | {heard, typed, outcome, model}' "$history" 2>/dev/null)
    echo "heard: ${entries:-no record entry since the press (Keep a Record off, or nothing heard)}"
    echo "daemon since the press: $(journalctl --user -u "$MYNA_UNIT" --since "@$1" --no-pager -o cat \
        | grep -E 'inject: final|ctrl: (release|capture|error)|backend' | tail -n 8 | tr '\n' '|')"
}

# The daemon with MYNA_DEBUG on or off (a service drop-in), restarted: the
# preedit it sends is logged only at that tier.
daemon_debug() {
    local dropin=$HOME/.config/systemd/user/${MYNA_UNIT}.d
    case $1 in
        on) mkdir -p "$dropin" && printf '[Service]\nEnvironment=MYNA_DEBUG=1\n' > "$dropin/debug.conf" ;;
        off) rm -f "$dropin/debug.conf" ;;
    esac
    systemctl --user daemon-reload
    daemon_restart
}

# The fake backend serving its streaming script (one unstable hypothesis
# ahead of the first segment) or its batch one; the daemon restarted after,
# so it learns the backend's mode afresh.
fake_streaming() {
    sudo snap set myna-fake-backend streaming="$1"
    wait_until 30 test -S /var/snap/myna-fake-backend/common/share/provider/myna.sock
    daemon_restart
}

# GNOME Shell's own process: its PID, and whether it has logged the
# IBusAttrList double free (#18) since the journal mark. Its leaked wrapper is
# finalized at a GJS collection, which runs about every 10 s.
shell_pid() { pgrep -xu "$USER" gnome-shell; }
shell_attr_list_criticals() {
    journalctl --user --no-pager --since "@$(cat "$JOURNAL_MARK")" _COMM=gnome-shell \
        | grep -c -e 'IBusAttrList has been finalized' -e "assertion 'G_IS_OBJECT (object)' failed"
}

# The pill is up while the daemon is still listening: it was not too late.
pill_while_listening() { pill_shows && dictation_state_is recording; }

# x11 CMD...: an X11 tool on the session's display, bounded: xwininfo given
# an empty id waits for a click (hud-draft hung 81 min on Xubuntu).
x11() { DISPLAY=${DISPLAY:-:0} timeout 5 "$@"; }
# The HUD's window id; fails while it is not mapped.
pill_id() {
    local id
    id=$(x11 xdotool search --onlyvisible --name '^myna-hud$' | head -1)
    [ -n "$id" ] && echo "$id"
}
# The active window's id, and whether it is the pill.
active_window() {
    if plasma; then
        kwin_windows | awk '$3 == 1 { print $1, ($2 == "myna-hud") }'
    else
        local id
        id=$(x11 xprop -root _NET_ACTIVE_WINDOW | sed 's/.*# //')
        echo "$id $([ "$id" = "$(printf '0x%x' "$(pill_id)")" ] && echo 1 || echo 0)"
    fi
}
active_window_save() { active_window > "$HOME/myna-shot/active.window"; }
# The active window is still the one `active_window_save` saw, and not the pill.
active_window_kept() {
    local now
    now=$(active_window)
    [ "$now" = "$(cat "$HOME/myna-shot/active.window")" ] && [ "${now##* }" = 0 ]
}

# The pill as the window manager sees it: mapped, a window that takes no
# input focus (an X11 notification-type window; a layer surface on KWin's
# overlay layer), bottom centre inside the work area (the panel is out of
# it). The numbers go to out/pill.txt for a human.
pill_placed() {
    local id out=$HOME/myna-shot/out/pill.txt x y w h wx wy ww wh
    if plasma; then
        kwin_windows > "$out"
        # KWin's geometry is fractional (a centred odd width sits at x.5).
        read -r x y w h < <(awk '$2 == "myna-hud" && $4 == 0 && $5 == 9 { printf "%d %d %d %d\n", $6 + 0.5, $7 + 0.5, $8 + 0.5, $9 + 0.5 }' "$out")
        read -r wx wy ww wh < <(awk '$1 == "workarea" { printf "%d %d %d %d\n", $2 + 0.5, $3 + 0.5, $4 + 0.5, $5 + 0.5 }' "$out")
        [ -n "$x" ] && [ -n "$wx" ] || return 1
    else
        export DISPLAY=${DISPLAY:-:0}
        id=$(pill_id) && [ -n "$id" ] || return 1
        {
            x11 xprop -id "$id" _NET_WM_WINDOW_TYPE WM_HINTS _NET_WM_STATE
            x11 xwininfo -id "$id"
            x11 xprop -root _NET_WORKAREA
        } > "$out" 2>&1
        grep -q '^_NET_WM_WINDOW_TYPE.*_NET_WM_WINDOW_TYPE_NOTIFICATION' "$out" || return 1
        grep -q 'Client accepts input or input focus: False' "$out" || return 1
        grep -q 'Map State: IsViewable' "$out" || return 1
        x=$(sed -n 's/.*Absolute upper-left X: *//p' "$out")
        y=$(sed -n 's/.*Absolute upper-left Y: *//p' "$out")
        w=$(sed -n 's/^ *Width: *//p' "$out")
        h=$(sed -n 's/^ *Height: *//p' "$out")
        read -r wx wy ww wh < <(sed -n 's/^_NET_WORKAREA.*= *//p' "$out" | tr -d ',' | cut -d' ' -f1-4)
    fi
    echo "pill $w x $h at $x,$y; work area $ww x $wh at $wx,$wy" >> "$out"
    # Inside, centred within 32 px, and within 120 px of the bottom.
    [ "$x" -ge "$wx" ] && [ $((x + w)) -le $((wx + ww)) ] \
        && [ "$y" -ge "$wy" ] && [ $((y + h)) -le $((wy + wh)) ] \
        && [ $(( (2 * x + w) - (2 * wx + ww) )) -le 64 ] && [ $(( (2 * wx + ww) - (2 * x + w) )) -le 64 ] \
        && [ $(( wy + wh - (y + h) )) -le 120 ]
}

# The HUD's window height as the window manager has it: the pill alone, or
# the pill with the held-text draft bubble above it.
hud_height() {
    if plasma; then
        kwin_windows | awk '$2 == "myna-hud" { print $9; exit }'
    else
        local id
        id=$(pill_id) || return 1
        x11 xwininfo -id "$id" | sed -n 's/^ *Height: *//p'
    fi
}
# The daemon holds dictated text back from the field (a setup step is on).
draft_held() { [ -n "$(dictation_prop DraftText)$(dictation_prop DraftTail)" ]; }
# Taller than any pill: the bubble (a 15pt line, its padding and the 14 px
# gap) is up above it.
draft_bubble_shows() {
    local height
    height=$(hud_height)
    [ -n "$height" ] && [ "$height" -gt 100 ]
}

# shell_crashes_unexplained: reads the Shell's journal (journalctl -o cat) and
# prints each "GNOME Shell crashed" line that is not the Shell's own teardown
# abort: tiling-assistant@ubuntu.com's PanelIndicator is destroyed from the
# collector once the Panel is disposed, and gjs then aborts ("mismatched
# hold/release on main loop") or the heap is found corrupt, as the session
# ends. It happens with no Myna extension installed (task
# shell-teardown-tiling-assistant-abort). A crash stays when that signature
# is not in the 600 lines before it, or when a frame of Myna's extension is
# within 600 before or 80 after.
# The second explained abort is a Shell stopped just after it started: the
# session bus is gone ("dbus_connection_send_with_reply() ... connection !=
# NULL" within 10 lines before the crash) and the Shell registered with GDM
# within the 600 lines before (the suite's relogin stops gdm under it). No
# Myna frame may be near it either.
shell_crashes_unexplained() {
    awk '
        { line[NR] = $0 }
        END {
            for (i = 1; i <= NR; i++) {
                if (line[i] !~ /GNOME Shell crashed/)
                    continue
                upstream = 0; mine = 0; started = 0; busgone = 0
                for (j = (i > 600 ? i - 600 : 1); j <= (i + 80 < NR ? i + 80 : NR); j++) {
                    if (j < i && line[j] ~ /offending signal was destroy on Gjs_extension_layoutsManager_PanelIndicator/)
                        upstream = 1
                    if (j < i && line[j] ~ /Registering session with GDM/)
                        started = 1
                    if (j < i && i - j <= 10 && line[j] ~ /dbus_connection_send_with_reply\(\) were incorrect, assertion "connection != NULL"/)
                        busgone = 1
                    if (line[j] ~ /extensions\/myna-shell@/ && line[j] !~ /already installed/)
                        mine = 1
                }
                if (started && busgone) upstream = 1
                if (!upstream || mine)
                    print line[i]
            }
        }'
}

# The HUD host's log carries no GTK critical (a layout bug the HUD survives).
hud_log_clean() { ! grep -q 'CRITICAL' "$HOME/myna-shot/out/hud-host.log"; }

# without_finalized_burst FILE: FILE minus one burst Settings logs at startup
# on Xubuntu resolute: exactly three GLib-GObject criticals in a row under one
# timestamp (object_ref '!object_already_finalized', then g_object_ref and
# g_object_unref on a non-object). The cause is unknown: it is neither GTK
# #8286 nor the default style race, and resolute's GTK 4.22.4 does not
# reproduce either (task settings-startup-gobject-critical-xfce). The native
# settings suite runs Settings under gdb with fatal criticals to get its
# backtrace; this tolerance goes once that names the cause. Any other
# critical, or a part of the burst alone, stays.
without_finalized_burst() {
    awk '
        function stamp(l) { return match(l, /\*\*: [0-9:.]+:/) ? substr(l, RSTART, RLENGTH) : "" }
        function is(l, what) { return l ~ ("^\\(myna-config:[0-9]+\\): GLib-GObject-CRITICAL \\*\\*: [0-9:.]+: " what " failed$") }
        NF { line[n++] = $0 }
        END {
            for (i = 0; i < n; i++) {
                if (is(line[i], "object_ref: assertion \x27!object_already_finalized\x27") \
                    && is(line[i + 1], "g_object_ref: assertion \x27G_IS_OBJECT \\(object\\)\x27") \
                    && is(line[i + 2], "g_object_unref: assertion \x27G_IS_OBJECT \\(object\\)\x27") \
                    && stamp(line[i]) == stamp(line[i + 1]) && stamp(line[i]) == stamp(line[i + 2])) {
                    i += 2
                    continue
                }
                print line[i]
            }
        }' "$1"
}

# app_log_clean FILE: Settings' log holds no GTK or GLib critical or warning.
# Allowed: GTK 4.24's X11 frame-timings warning, exactly that line
# (task gtk-frame-timings-upstream-followup), and the startup burst above.
app_log_clean() {
    ! without_finalized_burst "$1" | grep -v "Theme parser error" \
        | grep -Ev '^\(myna-config:[0-9]+\): Gdk-WARNING \*\*: [0-9:.]+: gdk_frame_timings_submitted\(\) called on submitted frame\.$' \
        | grep -E "CRITICAL|-WARNING|\*\* *\("
}

# A checkpoint screenshot of the whole desktop, collected by run-suite.sh as
# artifacts/screenshots/SUITE/NAME.png (SUITE: $CHECKPOINT_SUITE, else
# dictation). KWin lets only Spectacle take one.
checkpoint() {
    local png=$HOME/myna-shot/out/shots/${CHECKPOINT_SUITE:-dictation}/$1.png
    mkdir -p "${png%/*}"
    if plasma; then
        spectacle -b -n -f -o "$png" >>"$HOME/myna-shot/out/spectacle.log" 2>&1
    else
        import -window root "$png"
    fi
}

# Hold the backend still, so the daemon waits in `finalizing` for as long as a
# screenshot takes (the fake's transcript is otherwise back in milliseconds).
# The backend runs as root; the bracket keeps pkill from matching its own
# command line.
backend_freeze() { sudo pkill -STOP -f '[-]-adapter fake'; }
backend_thaw() { sudo pkill -CONT -f '[-]-adapter fake'; }

# The speech clip, looped on the virtual speaker whose monitor is the default
# microphone: the speaker never falls silent, so no case races the clip.
mic_start() {
    ( while :; do pw-cat --playback --target $MIC_SINK "$1" || sleep 1; done ) >/dev/null 2>&1 &
    echo $! > "$HOME/myna-shot/mic.pid"
}

mic_stop() {
    kill "$(cat "$HOME/myna-shot/mic.pid")" 2>/dev/null
    pkill -x pw-cat
    true
}

# The field app in the desktop's own toolkit: Qt on Plasma, else GTK4.
field_start() {
    local toolkit=()
    mkdir -p "$HOME/myna-shot/out"
    rm -f "$FIELD_STATE"
    session_env
    ! plasma || toolkit=(--qt)
    # GTK would otherwise parse the desktop's (GTK3) theme and warn about it.
    GTK_THEME=Adwaita setsid "$HOME/myna-shot/field-app.py" "${toolkit[@]}" "$FIELD_STATE" \
        >"$HOME/myna-shot/out/field-app.log" 2>&1 </dev/null &
    wait_until 30 test -s "$FIELD_STATE"
}
field_action() { # NAME [FIELD]
    local param='[]'
    [ -z "${2:-}" ] || param="[<\"$2\">]"
    gdbus call --session --dest $FIELD --object-path $FIELD_PATH \
        --method org.freedesktop.Application.ActivateAction "$1" "$param" '{}' >/dev/null
}
# The field's state every 200 ms into FILE until field_sample_stop: when a
# segment lands against the key, the focus and the daemon's log.
field_sample_start() {
    rm -f "$1"
    ( while :; do echo "$(date +%T.%N) $(jq -c '[.plain,.focus,.active]' "$FIELD_STATE" 2>/dev/null)" >> "$1"; sleep 0.2; done ) >/dev/null 2>&1 &
    echo $! > "$HOME/myna-shot/sampler.pid"
}
field_sample_stop() { kill "$(cat "$HOME/myna-shot/sampler.pid")" 2>/dev/null; true; }
field_get() { jq -r ".$1" "$FIELD_STATE"; }
field_is() { [ "$(field_get "$1")" = "$2" ]; }
# Whether a field's text has PATTERN in it, whatever its case.
field_has() { field_get "$1" | grep -qiE -- "$2"; }
# Whether PATTERN is in a field's text exactly once: a dictation typed twice is not.
field_has_once() { [ "$(field_get "$1" | grep -oiE -- "$2" | wc -l)" = 1 ]; }
# Focus a field and wait until the toolkit confirms the window is the active
# one and the field holds the focus.
field_focus() {
    overview_leave
    field_action focus "$1"
    wait_until 20 field_is focus "$1" && wait_until 20 field_is active true
}
# A window with no text field, opened as a person opens another application:
# it takes the focus from the field app. `other_window_stop` closes it.
other_window_start() {
    session_env
    GTK_THEME=Adwaita setsid "$HOME/myna-shot/other-window.py" \
        >"$HOME/myna-shot/out/other-window.log" 2>&1 </dev/null &
    echo $! > "$HOME/myna-shot/other-window.pid"
}
other_window_stop() { kill "$(cat "$HOME/myna-shot/other-window.pid")" 2>/dev/null; true; }
field_clear() { field_action clear; wait_until 5 field_is plain ""; }

# orca_said FILE: the SPEECH OUTPUT lines of an Orca debug log as one line,
# without the full stops that end a phrase: GNOME's Orca speaks "Next push
# button." and Plasma's "Next button".
orca_said() { sed -n "s/.*SPEECH OUTPUT: '\(.*\)' *\$/\1/p" "$1" | tr '\n' ' ' | sed -E 's/[.]( |$)/\1/g'; }

# Virtual devices that come and go, for the device-chaos suite: a source
# (what a USB or Bluetooth microphone is to the graph) that hears the e2e
# speaker, kept alive by a pw-loopback process. plug NAME [CHANNELS RATE]
# makes it, unplug NAME is the cable pulled.
plug() {
    local name=$1 pos=${2:-"FL FR"} rate=${3:-48000}
    setsid pw-loopback -n "chaos-$name" -m "[ $pos ]" \
        --capture-props="target.object=$MIC_SINK stream.capture.sink=true node.passive=true audio.rate=$rate" \
        --playback-props="media.class=Audio/Source node.name=$name node.description=$name audio.rate=$rate" \
        >/dev/null 2>&1 </dev/null &
    echo $! > "$HOME/myna-shot/plug-$name.pid"
    wait_until 10 node_id "$name" >/dev/null
}
unplug() { kill "$(cat "$HOME/myna-shot/plug-$1.pid")" 2>/dev/null; wait_until 10 sh -c "! pw-dump | jq -e '.[]|select(.info.props[\"node.name\"]==\"$1\")' >/dev/null"; }
node_id() { pw-dump | jq -er ".[]|select(.info.props[\"node.name\"]==\"$1\")|.id" | head -1; }
# The user's audio stack restarted, as an upgrade or a crash does; the virtual
# speaker and microphone come back from the drop-in, and the speaker is fed
# again by mic_start's loop.
pipewire_restart() {
    systemctl --user restart pipewire.socket pipewire pipewire-pulse wireplumber
    wait_until 30 node_id myna-e2e-mic >/dev/null && mic_make_default
}
default_source_set() { wpctl set-default "$(node_id "$1")"; }

# chaos_outcome LABEL SECONDS: watch the dictation for SECONDS after a change
# to the graph, timeline in out/chaos-LABEL.log. Prints "ended:STATE" the
# moment it leaves recording, else at the end "carried-on" (audio above the
# floor in the last 4 s: the clip has pauses) or "silent" (still recording, the audio gone).
chaos_outcome() {
    local deadline=$((SECONDS + $2)) state peak heard="" log=$HOME/myna-shot/out/chaos-$1.log
    : > "$log"
    while [ $SECONDS -lt $deadline ]; do
        state=$(dictation_prop State) peak=$(dictation_prop AudioPeak)
        echo "$(date +%T.%N) state=$state peak=$peak err=$(dictation_prop LastError)" >> "$log"
        [ "$state" = recording ] || { echo "ended:$state"; return 0; }
        ! awk -v p="$peak" 'BEGIN { exit !(p > 0.01) }' || heard=$SECONDS
        sleep 0.3
    done
    if [ -n "$heard" ] && [ $((SECONDS - heard)) -le 4 ]; then echo carried-on; else echo silent; fi
}
# The message the pill would show: set after any ending that was not a stop.
# chaos_message [TEXT]: the daemon reports an error, one that says TEXT if given.
chaos_message() {
    local message
    message=$(dictation_prop LastError)
    [ -n "$message" ] && { [ -z "${1:-}" ] || [[ $message == *"$1"* ]]; }
}
