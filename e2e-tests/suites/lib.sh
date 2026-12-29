# shellcheck shell=bash
# Helpers every suite gets by sourcing "$SUITE_LIB" (run-suite.sh exports
# VM and REL; a suite runs on the host and reaches the VM through lxc).
#
#   shot [shot.sh options] [steps]   drive the app (tools/shot.sh)
#   on "command"                     run in the VM as the autologin user
#   assert_on "description" "cmd"    remote assertion, tallied
#   assert_shortcut_bound            the dictation key is in the desktop's store
#   assert_input_method_up           the injector's input method is running
#   suite_status                     exit 1 if any assertion failed or
#   gnome_relogin                    a fresh GNOME login (extensions rescanned)
#   session_shot NAME                the real session, shots/<suite>/NAME.png
#
# DESKTOP (gnome|xubuntu|kde) is exported by run-suite.sh. Where the desktops
# legitimately differ, the difference lives here, not in the suites.

# shellcheck source=e2e-tests/vm/lib.sh
source "$(dirname "${BASH_SOURCE[0]}")/../vm/lib.sh"

FAILED=0

# The clip that loops on the virtual microphone (Sister Carrie, read aloud):
# words from each of its sentences, as the loop may be at any of them. Not the
# name: a model writes Carrie, Kerry or Carey.
# shellcheck disable=SC2034 # used by the suites
CLIP_WORDS='satisfactor|glad to wait|tomorrow|talk to her|as usual|get away|letters|impulse|four words|devil|wrinkles|his brow'

# step_hang_dump: what a step that ran too long was waiting for, kept in the
# VM's out/ (which the runner pulls): the process tree with the kernel wait
# of each, and the shot driver's Python stacks (it dumps them on SIGUSR1).
# shellcheck disable=SC2016 # expands in the VM
step_hang_dump() {
    lxc exec "$VM" -- bash -c '
        out=/home/ubuntu/myna-shot/out; mkdir -p "$out"
        f=$out/hang-$(date +%H%M%S).txt
        { echo "== step over '"$1"' s"; date; ps -eo pid,ppid,stat,wchan:28,etime,args --forest | grep -Ev '\[[^]]+\]$' | cut -c1-200
          pkill -USR1 -f "[s]hot-driver.py"; sleep 6
          echo "== driver stacks"; cat "$out/driver-stack.txt" 2>/dev/null
          echo "== snap changes"; snap changes 2>&1 | tail -n 15
          echo "== snap tasks of the last change"; snap tasks "$(snap changes 2>/dev/null | awk "NR>1 {id=\$1} END {print id}")" 2>&1 | head -n 40
          echo "== snapd journal"; sudo journalctl -u snapd --no-pager -o short-precise --since "-15 min" 2>&1 | tail -n 150; } > "$f" 2>&1
        chown ubuntu: "$f"
        pkill -x myna-config; pkill -f "[s]hot-driver.py"; true' || true
}

# on CMD: run it in the VM, at most E2E_STEP_LIMIT s (300). A step that hangs
# is dumped by step_hang_dump and ended, so the suite fails in minutes with
# the cause kept, not at the job's cap.
on() {
    local limit=${E2E_STEP_LIMIT:-300} pid wd rc hung
    hung=$(mktemp "${TMPDIR:-/var/tmp}/step-hung.XXXXXX")
    on_vm "$VM" "$1" <&0 &
    pid=$!
    (
        exec >/dev/null 2>&1
        sleep "$limit" &
        trap 'kill $!; exit 0' TERM
        wait $!
        echo hung > "$hung"
        step_hang_dump "$limit"
        pkill -P "$pid"
        kill "$pid"
    ) &
    wd=$!
    wait "$pid"
    rc=$?
    kill "$wd" 2>/dev/null
    wait "$wd" 2>/dev/null
    if [ -s "$hung" ]; then
        echo "FAIL: a step ran over ${limit} s and was ended; see out/hang-*.txt: ${1:0:120}" >&2
        rc=124
    fi
    rm -f -- "$hung"
    return $rc
}

DESKTOP=${DESKTOP:-$E2E_DESKTOP}

# The app runs on the real display of an X11 desktop, so its screenshots show
# the panel, theme and pill; xdotool cannot drive a Wayland session, so on
# GNOME and Plasma it runs under Xvfb.
SHOT_DISPLAY=xvfb
[ "$DESKTOP" != xubuntu ] || SHOT_DISPLAY=real

shot() { on "myna-shot/shot.sh --display $SHOT_DISPLAY $(printf '%q ' "$@")"; }

# apt_install PACKAGE...: the apt-get install line the suites run in a VM. A
# stalled mirror connection gives up after 30 s and is tried again, where
# apt's own 120 s with no retry let one choices-steps install run
# past the step limit with dpkg not yet started.
apt_install() {
    local proxy
    proxy=$(apt_proxy)
    echo "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q -o Acquire::http::Timeout=30 -o Acquire::Retries=3 ${proxy:+-o Acquire::http::Proxy=$proxy} $*"
}

# apt_refresh_install PACKAGE...: the same after an apt-get update, for a package
# the image may not carry; the update gets the same stalled-connection guard.
apt_refresh_install() {
    echo "sudo apt-get update -qq -o Acquire::http::Timeout=30 -o Acquire::Retries=3 && $(apt_install "$@")"
}

# assert_apt DESCRIPTION PACKAGE... [-- THEN]: assert_on for an apt install
# whose output is kept in out/apt-install.log and, on a failure, shown.
assert_apt() {
    local desc=$1 then='' pkgs=() log=myna-shot/out/apt-install.log
    shift
    while [ $# -gt 0 ]; do
        if [ "$1" = -- ]; then then=$2; break; fi
        pkgs+=("$1"); shift
    done
    if on "mkdir -p myna-shot/out; { $(apt_install "${pkgs[@]}"); } >>$log 2>&1${then:+ && $then}"; then
        echo "PASS: $desc"
    else
        echo "FAIL: $desc"; FAILED=1
        echo "-- apt's output, the tail of $log:"
        on "tail -n 30 $log" 2>&1 | sed 's/^/    /'
    fi
}

assert_on() {
    if on "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}

# assert_soon "description" "cmd": like assert_on, for state that settles
# after the UI has moved on (a daemon restarting); polls for 30 s.
assert_soon() {
    if on "for _ in \$(seq 150); do { $2; } >/dev/null 2>&1 && exit 0; sleep 0.2; done; exit 1"; then
        echo "PASS: $1"
    else
        echo "FAIL: $1"; FAILED=1
    fi
}

# install_voices COMPONENT...: myna-piper with those voice components,
# connected to the daemon, which is restarted to see the mount. From the
# directory of a local pack (E2E_PIPER_DIR) when set, else the store, from
# the backends' channel (myna-piper was never released to plain edge).
install_voices() {
    local comp spec=myna-piper files=()
    if [ -n "${E2E_PIPER_DIR:-}" ]; then
        files=("$E2E_PIPER_DIR"/myna-piper_*.snap)
        for comp in "$@"; do files+=("$E2E_PIPER_DIR/myna-piper+$comp"*.comp); done
        lxc exec "$VM" -- mkdir -p /root/piper
        lxc file push "${files[@]}" "$VM/root/piper/" || return 1
        lxc exec "$VM" -- sh -c 'snap install --dangerous /root/piper/*.snap /root/piper/*.comp' || return 1
    else
        for comp in "$@"; do spec+="+$comp"; done
        lxc exec "$VM" -- snap install "$spec" "$BACKEND_CHANNEL_OPT" || return 1
    fi
    on "sudo snap connect myna-piper:hardware-observe && sudo snap connect myna:backend myna-piper:provider && systemctl --user restart snap.myna.myna.service"
}

# voice_read VOICE: a command that succeeds once myna-piper read a text with
# VOICE since the VM time held in \$SINCE.
voice_read() {
    echo "sudo journalctl -u snap.myna-piper.server.service --since \"$SINCE\" | grep -q '$1: [0-9]* sentences'"
}

# poll "command": a shot.sh step that waits, up to 30 s, for a command run in
# the VM to succeed, so a flow waits on machine state rather than a sleep.
# shellcheck disable=SC2016 # the loop runs in the VM
poll() { printf 'sh:for _ in $(seq 150); do { %s; } >/dev/null 2>&1 && exit 0; sleep 0.2; done; exit 1' "$1"; }

# The step that waits for the cancel agent (shot --polkit cancel) to have
# dismissed a prompt: what follows is the app's reaction to the dismissal.
# shellcheck disable=SC2034 # used by the suites
PROMPT_DISMISSED=$(poll 'grep -q dismissing out/agent.log')

# The dictation key set up by onboarding, in the desktop's own shortcut store:
# a media-keys custom keybinding on GNOME, an xfsettingsd custom command on
# Xfce, where it is only live while /commands/custom/override is true, and a
# kglobalaccel command shortcut on Plasma (Qt's Meta+J, four keys a sequence).
# shellcheck disable=SC2016 # the commands expand in the VM
assert_shortcut_bound() {
    case $DESKTOP in
        gnome) assert_on "Super+J custom shortcut written (dconf)" \
            'dconf read /org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/myna/binding | grep -q Super' ;;
        xubuntu) assert_on "Super+J custom shortcut written (xfconf)" \
            'xfconf-query -c xfce4-keyboard-shortcuts -lv | grep "^/commands/custom/<Super>" | grep -q com.canonical.Myna.Dictation \
            && [ "$(xfconf-query -c xfce4-keyboard-shortcuts -p /commands/custom/override)" = true ]' ;;
        kde) assert_soon "Super+J command shortcut bound (kglobalaccel)" \
            'gdbus call --session -d org.kde.kglobalaccel -o /kglobalaccel -m org.kde.KGlobalAccel.globalShortcutsByKey \
                "([268435530, 0, 0, 0],)" "(0,)" | grep -q "com\.canonical\.Myna\.Toggle-"' ;;
    esac
}

# The input method dictated text goes through: ibus-daemon on every desktop,
# and what makes the session use it: the environment toolkits read on Xfce,
# KWin's input method on Plasma.
# shellcheck disable=SC2016 # the commands expand in the VM
assert_input_method_up() {
    assert_on "ibus-daemon is running" 'pgrep -u "$USER" -x ibus-daemon >/dev/null'
    case $DESKTOP in
        xubuntu) assert_on "the Xfce session selects IBus" \
            'systemctl --user show-environment | grep -qx "GTK_IM_MODULE=ibus"' ;;
        kde) assert_on "KWin runs IBus as its input method" \
            'kreadconfig6 --file kwinrc --group Wayland --key InputMethod | grep -q IBus' ;;
    esac
}

# What the myna-config deb adds for the indicator on Xfce and Plasma, put in
# place in the running session as installing the deb does: the HUD host and
# its autostart entry, which only the next login would start.
install_hud_host_entry() {
    [ "$DESKTOP" != gnome ] || return 0
    local entry
    entry=$(dirname "${BASH_SOURCE[0]}")/../../client/myna-config/data/com.canonical.Myna.HudHost.desktop
    lxc file push "$entry" "$VM/etc/xdg/autostart/"
    on 'sudo install -D -m 0755 myna-shot/myna-hud-host /usr/libexec/myna-config/myna-hud-host'
}

# The indicator's host is up: the HUD host the autostart entry names, on Xfce
# and Plasma.
# shellcheck disable=SC2016 # the command expands in the VM
assert_hud_host_up() {
    [ "$DESKTOP" != gnome ] || return 0
    assert_soon "the HUD host is running" 'pgrep -u "$USER" -x myna-hud-host'
}

# The caption window (myna.captions, class com.canonical.Myna.Captions) is
# mapped on the real session, and photographed where the desktop allows: KWin
# lists it for Plasma (a layer surface, named for its process) and Spectacle photographs it; on Xfce it is on the
# display the shot sees. GNOME's Shell offers a client no window list, so
# there the bus name and the process are the assertion.
# shellcheck disable=SC2016 # the commands expand in the VM
assert_caption_window() {
    case $DESKTOP in
        kde)
            assert_on "KWin shows the caption window" \
                '. myna-shot/dictation-lib.sh; session_env; kwin_windows | grep -qE " (com.canonical.Myna.Captions|myna-captions) "'
            on 'mkdir -p myna-shot/out/shots/setups; spectacle -b -n -f -o myna-shot/out/shots/setups/13-caption-window.png' >/dev/null 2>&1 || true ;;
        xubuntu)
            assert_on "the caption window is mapped on the X11 display" \
                'DISPLAY=${DISPLAY:-:0} xdotool search --onlyvisible --name "^Captions" | grep -q .' ;;
    esac
}

suite_status() {
    [ $FAILED -eq 0 ] || { echo "suite had failures" >&2; exit 1; }
}

# The accessible role GTK reports for plain buttons differs by toolkit
# (noble's 4.14 says "push button", newer say "button").
BTN=button
[ "$REL" != noble ] || BTN="push button"
# And a radio in a popover is a "check box" there.
RADIO="radio button"
[ "$REL" != noble ] || RADIO="check box"
# And a switch is a "check box" there too.
SWITCH=switch
[ "$REL" != noble ] || SWITCH="check box"
export BTN RADIO SWITCH

# A fresh GNOME login in the running VM, so gnome-shell scans the extension
# directories again (the deb installed mid-session; the shell only scans at
# start). The VM's GDM autologin fires once per boot, so stopping and
# starting gdm3 is the log out and in: the session, the shell and every
# client of it go, the user manager (PipeWire, the myna daemon) stays. The
# VM images set disable-user-extensions, which no real desktop has; it is
# cleared once the old session is gone, not before: the running Shell would
# load the enabled extensions at that moment and start their renderer while
# gdm3 stops it, and a Shell that dies there makes GNOME disable every
# extension for the next login.
# The field app and anything else started from the old session must be
# started again after it. Waits for the shell to answer and reports the
# extension's state (1 = active).
# gnome_relogin [LIST]: LIST, a gsettings array, is set as enabled-extensions
# once the old Shell is gone. Set before, a system extension (Myna's is in
# /usr/local/share) loads in the Shell that is being stopped and starts its
# renderer there: the native hud-gnome run 51132563005 lost its Shell to that.
# shellcheck disable=SC2120 # the extensions list is optional
gnome_relogin() {
    local _ old new enable=${1:-}
    old=$(lxc exec "$VM" -- pgrep -u ubuntu -x gnome-shell 2>/dev/null)
    # The old session closes seconds after gdm3 stops; an autologin started
    # while it lingers never registers and gdm3 falls back to the greeter.
    lxc exec "$VM" -- sh -s "$old" <<'EOF'
systemctl stop gdm3
for _ in $(seq 60); do
    loginctl list-sessions --no-legend | awk '$3 == "ubuntu" {print $1}' |
        while read -r s; do loginctl show-session "$s" -p Class --value; done |
        grep -qx user || break
    sleep 1
done
# The session record goes before the Shell has finished dying.
[ -z "$1" ] || for _ in $(seq 30); do kill -0 "$1" 2>/dev/null || break; sleep 1; done
EOF
    [ -z "$enable" ] || on "gsettings set org.gnome.shell enabled-extensions \"$enable\""
    on 'gsettings set org.gnome.shell disable-user-extensions false'
    lxc exec "$VM" -- systemctl start gdm3
    # The autologin session can open with no Shell in it (run 52216400810:
    # session opened, no gnome-session, nothing for 5 minutes). Once more.
    local try
    for try in 1 2; do
        for _ in $(seq 60); do
            new=$(lxc exec "$VM" -- pgrep -u ubuntu -x gnome-shell 2>/dev/null)
            [ -n "$new" ] && [ "$new" != "$old" ] && break
            sleep 2
        done
        [ -n "$new" ] && [ "$new" != "$old" ] && break
        echo "note: no new GNOME Shell 120 s after gdm3 started (try $try); gdm and session journal:" >&2
        lxc exec "$VM" -- sh -c 'journalctl -b --no-pager -o short-precise -n 400 2>/dev/null |
            grep -iE "gdm|gnome-session|org.gnome.Shell@|session-[0-9]+|logind.*[Ss]ession" | tail -40' >&2 || true
        [ "$try" = 2 ] || { lxc exec "$VM" -- systemctl restart gdm3; sleep 5; }
    done
    for _ in $(seq 60); do
        on "$(session_up)" >/dev/null 2>&1 && break
        sleep 2
    done
    # An enabled Myna extension is loaded while the Shell finishes starting.
    if on 'gsettings get org.gnome.shell enabled-extensions' 2>/dev/null | grep -q myna-shell; then
        for _ in $(seq 30); do
            on "$EXTENSION_INFO" 2>/dev/null | grep -q "'state': <[0-9.]*>" && break
            sleep 1
        done
    fi
    sleep 2
}

# Our extension's info, from the shell itself as Settings asks: the
# org.gnome.Shell.Extensions name is D-Bus activated, and noble's image lacks
# its program.
EXTENSION_INFO='gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Extensions.GetExtensionInfo myna-shell@canonical.com'

# The extension's state number after a login (1 is active), 0 when unknown.
extension_state() {
    on "$EXTENSION_INFO | grep -o \"'state': <[0-9.]*>\" | grep -o '[0-9]' | head -1"
}

# session_shot NAME: the real GNOME session through the screenshot portal,
# kept beside the suite's other shots (the overlay is only on this screen).
session_shot() {
    on "mkdir -p myna-shot/out/shots/${SUITE_NAME:-session} && myna-shot/portal-shot.sh myna-shot/out/shots/${SUITE_NAME:-session}/$1.png"
}

# The channel a suite installs a store backend from: the run's
# (E2E_BACKEND_CHANNEL, the commit's own), else plain edge. Suites never
# name one themselves (test_e2e_runner.py).
export BACKEND_CHANNEL_OPT="--channel=${E2E_BACKEND_CHANNEL:-latest/edge}"
