#!/bin/bash
# Lab probe (Xfce noble, Flatpak 1.14): does any client in a runtime-50
# sandbox get the session bus through xdg-dbus-proxy? gdbus is the runtime's
# own, so Myna is not involved.
# Push: flatpak-lib.sh. Run with BINS=none FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086,SC2329 # remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
session_env
{ flatpak --version; dpkg -l xdg-dbus-proxy flatpak libglib2.0-0t64 2>&1 | tail -n 3 | cut -c1-80; } | tee out/versions.txt
log "gdbus in the sandbox: $(flatpak run --command=gdbus com.canonical.Myna call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetId 2>&1 | head -n 3)"
log "gdbus on the host: $(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetId 2>&1 | head -n 3)"
log "flatpak runtime glib: $(flatpak run --command=gdbus com.canonical.Myna --version 2>&1 | head -n 1)"
log "done"
