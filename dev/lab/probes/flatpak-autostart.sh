#!/bin/bash
# Lab probe (GNOME, Xfce): how the daemon in the Flatpak starts without a
# terminal. (a) The Background portal: the sandbox asks for autostart, and the
# session's own autostart machinery (what login runs) starts the app from the
# file the portal wrote. (b) D-Bus activation: a call to the daemon's bus name
# starts the sandbox through the exported service file.
# Push: flatpak-lib.sh myna-desktop myna-parakeet.provider en-sentence.wav. Needs FP_BASE=1.
# shellcheck disable=SC2012,SC2016,SC2086 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
GRANTS=(--filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0)
session_env
mic_up en-sentence.wav
chmod +x ./myna-desktop
prop() { gdbus call --session --dest $DAEMON --object-path /com/canonical/Myna/Dictation \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
# Asking the bus whether the name has an owner does not start the service;
# reading a property of it does, so only this may look before a start.
owned() { gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.NameHasOwner $DAEMON | grep -q true; }
state_is() { [ "$(prop State)" = "$1" ]; }
stop_app() { flatpak kill "$APPID" 2>/dev/null; waiting 10 sh -c '! flatpak ps | grep -q com.canonical.Myna'; }

# The D-Bus service file the export carries: build-finish rewrites Exec to flatpak run.
mkdir -p dbus
cat > "dbus/$DAEMON.service" <<S
[D-BUS Service]
Name=$DAEMON
Exec=/app/bin/myna-desktop --spawn-providers /app/engines
S
FP_BASE=1 FINISH_ARGS="${GRANTS[*]}" build_app "$APPID" myna-desktop myna-desktop
# The finish-args the real app ships with, so a bare `flatpak run` and activation need no flags.
log "installed: $(flatpak --user list --app --columns=application,runtime | tr '\t' ' ')"

# (a) Background portal, from inside the sandbox
log "sandbox tools: $(flatpak run --command=sh $APPID -c 'command -v gdbus python3 | tr "\n" " "')"
flatpak permission-set background background "$APPID" yes
flatpak run --command=sh $APPID -c '
gdbus monitor --session --dest org.freedesktop.portal.Desktop > /var/tmp/bg-monitor.log 2>&1 &
sleep 1
gdbus call --session --dest org.freedesktop.portal.Desktop --object-path /org/freedesktop/portal/desktop \
    --method org.freedesktop.portal.Background.RequestBackground "" \
    "{\"reason\": <\"Dictation shortcut and daemon\">, \"autostart\": <true>, \"background\": <true>, \"commandline\": <[\"myna-desktop\", \"--spawn-providers\", \"/app/engines\"]>, \"handle_token\": <\"t1\">}"
sleep 4; cat /var/tmp/bg-monitor.log; kill %1' > out/background-request.txt 2>&1
log "background request: $(tr '\n' ' ' < out/background-request.txt | cut -c1-400)"
ls -la ~/.config/autostart/ > out/autostart-ls.txt 2>&1
cp ~/.config/autostart/"$APPID".desktop out/autostart.desktop 2>/dev/null
log "autostart file: $(grep -E '^(Exec|X-Flatpak)' out/autostart.desktop | tr '\n' ' ')"

# What a login runs for it: systemd's XDG autostart generator turns the file into a unit.
systemctl --user daemon-reload
unit="app-$APPID@autostart.service"
systemctl --user cat "$unit" > out/autostart-unit.txt 2>&1
log "generated unit $unit: $(systemctl --user is-enabled "$unit" 2>&1 | head -1)"
case $LAB_DESKTOP in
    gnome) ;;
esac
log "before the unit starts: name owned=$(owned && echo yes || echo no)"
systemctl --user start "$unit" 2>> out/autostart-start.log
waiting 120 owned; log "(a) autostart unit start -> name owned=$(owned && echo yes || echo no), unit $(systemctl --user is-active "$unit")"
waiting 60 state_is idle; log "(a) daemon state=$(prop State)"
systemctl --user status "$unit" --no-pager > out/autostart-status.txt 2>&1
stop_app; systemctl --user stop "$unit" 2>/dev/null
log "after stop: name owned=$(owned && echo yes || echo no)"

# (b) D-Bus activation
ls -la ~/.local/share/flatpak/exports/share/dbus-1/services/ > out/dbus-services.txt 2>&1
cat ~/.local/share/flatpak/exports/share/dbus-1/services/*.service >> out/dbus-services.txt 2>&1
log "exported service file: $(grep -E '^(Name|Exec)' ~/.local/share/flatpak/exports/share/dbus-1/services/$DAEMON.service 2>&1 | tr '\n' ' ')"
log "XDG_DATA_DIRS has the exports: $(echo "$XDG_DATA_DIRS" | tr ':' '\n' | grep -c flatpak/exports)"
log "before activation: name owned=$(owned && echo yes || echo no)"
timeout 60 gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.StartServiceByName $DAEMON 0 > out/activation.txt 2>&1
log "StartServiceByName -> $(tr '\n' ' ' < out/activation.txt | cut -c1-300)"
log "(b) D-Bus activation -> name owned=$(owned && echo yes || echo no)"
waiting 60 state_is idle; log "(b) daemon state=$(prop State), sandbox: $(flatpak ps --columns=application,pid | tr '\t' ' ')"
flatpak ps --columns=application,pid > out/flatpak-ps.txt 2>&1
stop_app
mic_down
log "done"
