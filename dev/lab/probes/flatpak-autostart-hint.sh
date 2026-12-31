#!/bin/bash
# Lab probe (Xfce resolute, any desktop without a Background portal backend):
# what Settings tells a user whose desktop cannot start the Flatpak at login.
#   1. Without xdg-desktop-portal-xapp the daemon's autostart request gets no
#      answer, `Setup` says so, and Settings' Diagnostics page shows the
#      warning with the package that fixes it.
#   2. With the package installed and the app started again, the same request
#      writes the autostart file, `Setup` is silent and the warning is gone.
# The probe fails (exit 1, "FAIL:" lines in out/steps.log) when either state
# is not what is described. Screenshots: out/1-without-portal.png and
# out/2-with-portal.png.
# Push: flatpak-lib.sh myna-desktop myna-config portal-shot.sh shot-driver.py.
#       Run with BINS="bin=myna-desktop:myna-desktop bin=myna-config:myna-config"
#       FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086,SC2317,SC2329 # ls of known names, remote quoting, sudo with a redirect to our own file, word lists, predicates run by `waiting`
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
HINT="Myna will not start when you log in"
PACKAGE=xdg-desktop-portal-xapp
session_env
chmod +x ./myna-desktop ./myna-config
prop() { gdbus call --session --dest $DAEMON --object-path $OBJ \
    --method org.freedesktop.DBus.Properties.Get $DAEMON "$1" 2>/dev/null | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
state_is() { [ "$(prop State)" = "$1" ]; }
FAILED=0
fail() { FAILED=1; log "FAIL: $*"; }
GRANTS=(--filesystem="$HOME/lab:ro" --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0)
AUTOSTART=$HOME/.config/autostart/$APPID.desktop

# look TAG: the app (daemon, then Settings), the Setup text, the autostart file
# and the Diagnostics page, photographed and dumped.
look() {
    local tag=$1
    rm -f "$AUTOSTART"
    flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-desktop" "$APPID" "${SPAWN[@]}" > "out/app-$tag.log" 2>&1 &
    waiting 120 sh -c "busctl --user --no-pager list --acquired | grep -q $DAEMON" || fail "$tag: no daemon"
    waiting 120 state_is idle
    sleep 8
    log "$tag: Setup=$(prop Setup)"
    log "$tag: autostart file: $(ls "$AUTOSTART" 2>&1)"
    log "$tag: app.log: $(grep -i autostart "out/app-$tag.log" | tr '\n' ' ')"
    prop Setup > "out/setup-$tag.txt"
    ls "$AUTOSTART" > "out/autostart-file-$tag.txt" 2>&1
    flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-config" "$APPID" > "out/settings-$tag.log" 2>&1 &
    SETTINGS=$!
    sleep 12
    kill -0 $SETTINGS 2>/dev/null || fail "$tag: Settings is not running"
    # By accessible name through AT-SPI: the driver's pointer clicks look the window up by the
    # pid of `flatpak run`, which is not the sandboxed process that owns it.
    OUT_DIR=$PWD/out APP_PID=$SETTINGS timeout 150 python3 shot-driver.py \
        "waitfor:Diagnostics@page tab" "activate:Diagnostics@page tab" "waitfor:Refresh diagnostics" "settle:5" dump > "out/dump-$tag.txt" 2>&1 \
        || fail "$tag: the Diagnostics steps exited $?"
    snapshot "$tag"
    flatpak kill "$APPID" 2>/dev/null
    waiting 10 sh -c '! flatpak ps | grep -q com.canonical.Myna'
}

if dpkg -s $PACKAGE >/dev/null 2>&1; then fail "$PACKAGE is installed already: the without case cannot be shown"; fi
look 1-without-portal
grep -q '"autostart":"unavailable"' out/setup-1-without-portal.txt || fail "without the portal, Setup does not say autostart is unavailable"
[ -e "$AUTOSTART" ] && fail "without the portal an autostart file was written"
grep -q "$HINT" out/dump-1-without-portal.txt || fail "without the portal, Diagnostics does not show: $HINT"
grep -q "$PACKAGE" out/dump-1-without-portal.txt || fail "without the portal, Diagnostics does not name $PACKAGE"

log "installing $PACKAGE"
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q $PACKAGE > out/apt.log 2>&1 || fail "apt install $PACKAGE: $(tail -n 3 out/apt.log | tr '\n' ' ')"
systemctl --user restart xdg-desktop-portal xdg-desktop-portal-xapp 2>/dev/null
sleep 3
flatpak permission-set background background "$APPID" yes
look 2-with-portal
grep -q '"autostart":"unavailable"' out/setup-2-with-portal.txt && fail "with the portal, Setup still says autostart is unavailable"
[ -e "$AUTOSTART" ] || fail "with the portal no autostart file was written"
grep -q "$HINT" out/dump-2-with-portal.txt && fail "with the portal, Diagnostics still shows: $HINT"
# The page must have loaded for its silence to mean anything.
grep -q "Refresh diagnostics" out/dump-2-with-portal.txt || fail "the Diagnostics page did not load with the portal"

journalctl --user --no-pager -o cat > out/journal.txt 2>&1
log "done$([ "$FAILED" = 0 ] || echo ", with failures")"
exit "$FAILED"
