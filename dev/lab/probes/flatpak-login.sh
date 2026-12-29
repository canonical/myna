#!/bin/bash
# Lab probe (GNOME, KDE, Xfce): the app starts at login, from the Flatpak as installed,
# with no one starting it. The first run of the daemon (D-Bus activation, as a
# shortcut press does it) asks the Background portal for autostart; the
# portal's permission dialog is answered with BG_KEYS (uinput key names); then
# the session is ended (loginctl terminate-user) and a new one begun (the display manager,
# which logs in the autologin user as at boot), and the daemon must be on the
# bus with its engine a minute later, started by the desktop's autostart.
# Xfce has no Background portal: there the daemon must wait for activation.
# Push: flatpak-lib.sh uinput-keys.py portal-shot.sh. Run with BINS=none FP_PREBUILT=1.
# shellcheck disable=SC2012,SC2016,SC2086 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
session_env
owned() { gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.NameHasOwner $DAEMON 2>/dev/null | grep -q true; }
state() { gdbus call --session --dest $DAEMON --object-path $OBJ --method org.freedesktop.DBus.Properties.Get $DAEMON State 2>/dev/null; }
FAILED=0
fail() { FAILED=1; log "FAIL: $*"; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }

mkfifo keys.fifo
# shellcheck disable=SC2024 # the log is the user's own, sudo runs only the command
sudo setsid python3 uinput-keys.py keys.fifo > out/uinput.log 2>&1 < /dev/null &
for _ in $(seq 100); do grep -qx ready out/uinput.log 2>/dev/null && break; sleep 0.1; done
timeout 5 sh -c 'echo escape > keys.fifo'
sleep 1
log "session before: $(loginctl list-sessions --no-legend | tr -s ' ' | tr '\n' ';')"
log "autostart before: $(ls ~/.config/autostart 2>&1 | tr '\n' ' ')"
gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.StartServiceByName $DAEMON 0 > out/activation.txt 2>&1
log "daemon activated: $(tr '\n' ' ' < out/activation.txt)"
for i in 3 6 10; do sleep 3; snapshot "1-after-start-$i"; done
for k in ${BG_KEYS:-}; do log "answering the dialog: key $k"; timeout 5 sh -c "echo $k > keys.fifo"; sleep 1; done
sleep 5
snapshot 2-after-answer
MARK=~/.var/app/$APPID/config/myna-desktop/portal-autostart
log "marker: $(tr '\n' ' ' < "$MARK" 2>/dev/null)"
log "autostart file: $(ls ~/.config/autostart 2>&1 | tr '\n' ' '): $(grep -E '^(Exec|X-Flatpak)' ~/.config/autostart/$APPID.desktop 2>&1 | tr '\n' ' ')"
flatpak permissions background > out/permissions.txt 2>&1; log "permissions: $(grep -i myna out/permissions.txt | tr -s ' ' | tr '\n' ';')"
journalctl --user --no-pager -o cat > out/journal-1.txt 2>&1
AUTO=yes
if [ ! -s ~/.config/autostart/$APPID.desktop ]; then
    # Xfce has no Background portal: nothing starts the app at login, and a
    # shortcut press or the user starts it (D-Bus activation).
    [ "$LAB_DESKTOP" = xubuntu ] || { log "NO AUTOSTART FILE: nothing to prove at login"; exit 1; }
    AUTO=no; log "no autostart file on $LAB_DESKTOP: expecting the daemon to wait for activation after login"
fi

# A real logout, then a real login.
OLD=$(loginctl list-sessions --no-legend | awk '{print $1}' | tr '\n' ' ')
log "logout: ending the user's sessions ($OLD)"
sudo loginctl terminate-user "$USER"
sleep 5
log "login: restarting the display manager, whose autologin begins the session"
sudo systemctl restart display-manager
for _ in $(seq 120); do
    systemctl --user show-environment 2>/dev/null | grep -qE '^(WAYLAND_DISPLAY|DISPLAY)=' && break
    sleep 1
done
log "session after: $(loginctl list-sessions --no-legend | tr -s ' ' | tr '\n' ';') (before: $OLD)"
session_env
T0=$SECONDS
if [ "$AUTO" = no ]; then
    sleep 20
    if owned; then fail "the daemon runs without autostart"; else log "no daemon after login, as expected without a portal"; fi
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.StartServiceByName $DAEMON 0 > out/activation-2.txt 2>&1
    log "activation in the new session: $(tr '\n' ' ' < out/activation-2.txt)"
fi
waiting 150 owned; log "daemon name owned after $((SECONDS - T0)) s of the new session: $(owned && echo yes || echo NO)"
owned || fail "no daemon in the new session"
waiting 120 sh -c "$(declare -f state); DAEMON=$DAEMON OBJ=$OBJ; state | grep -q idle"
log "daemon state: $(state)"
systemctl --user list-units --no-legend 'app-*' > out/units.txt 2>&1; log "autostart units: $(awk '{print $1, $3, $4}' out/units.txt | tr '\n' ';')"
flatpak ps --columns=application,pid,instance > out/flatpak-ps.txt 2>&1; log "flatpak ps: $(tr '\t' ' ' < out/flatpak-ps.txt | tr '\n' ';')"
log "providers: $(ls "$XDG_RUNTIME_DIR/app/$APPID/providers" 2>&1 | tr '\n' ' ')"
snapshot 3-after-login
journalctl --user --no-pager -o cat -b > out/journal-2.txt 2>&1
log "done$([ "$FAILED" = 0 ] || echo ", with failures")"
exit "$FAILED"
