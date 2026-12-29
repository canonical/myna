#!/bin/bash
# Lab probe (KDE, Xubuntu): onboarding in the Flatpak with no IBus running on
# the host. Settings must say to start IBus on the computer (not to install a
# package), hold Next, and let it through once the host's IBus answers.
# Push: flatpak-lib.sh myna-desktop myna-config field-app.py portal-shot.sh
#       shot-driver.py. Run with BINS="bin=myna-desktop:myna-desktop
#       bin=myna-config:myna-config" FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086,SC2329 # remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
session_env
field_up
chmod +x ./myna-desktop ./myna-config
waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
FAILED=0
fail() { FAILED=1; log "FAIL: $*"; }
GRANTS=(--filesystem="$HOME/lab:ro" --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --filesystem=xdg-run/pipewire-0)
shot() { OUT_DIR=$PWD/out APP_PID=$SETTINGS timeout 90 python3 shot-driver.py "$@" > "out/$1.txt" 2>&1; }

IBUS=$(pgrep -u "$(id -u)" -x ibus-daemon | head -1)
[ -n "$IBUS" ] && kill "$IBUS"
waiting 10 sh -c "! pgrep -u $(id -u) -x ibus-daemon"
rm -f ~/.config/ibus/bus/*
log "ibus-daemon $IBUS stopped"

flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-desktop" "$APPID" "${SPAWN[@]}" > out/app.log 2>&1 &
waiting 120 sh -c "busctl --user --no-pager list --acquired | grep -q $DAEMON"
flatpak run "${GRANTS[@]}" --command="$HOME/lab/myna-config" "$APPID" > out/settings.log 2>&1 &
SETTINGS=$!
sleep 12
shot dump
snapshot 1-first
shot activate:Next "waitfor:outside this app" dump
cp out/activate:Next.txt out/page2-no-ibus.txt
snapshot 2-no-ibus
grep -q "outside this app" out/page2-no-ibus.txt || fail "page 2 does not say to start IBus on the computer"
grep -q "Install the" out/page2-no-ibus.txt && fail "page 2 tells the user to install a package"

ibus-daemon -dr --xim --panel disable > out/ibus-start.log 2>&1
sleep 6
{ pgrep -u "$(id -u)" -ax ibus-daemon; ls -la ~/.config/ibus/bus; ibus address; } > out/ibus-after.txt 2>&1
for _ in $(seq 12); do
    shot dump
    grep -q "outside this app" out/dump.txt || break
    sleep 5
done
snapshot 3-ibus-back
cp out/dump.txt out/page2-ibus.txt
grep -q "outside this app" out/page2-ibus.txt && fail "page 2 still asks for IBus after it started"
journalctl --user --no-pager -o cat > out/journal.txt 2>&1
flatpak kill "$APPID" 2>/dev/null
log "done$([ "$FAILED" = 0 ] || echo ", with failures")"
exit "$FAILED"
