#!/bin/bash
# Lab probe (Xfce noble): the noble SRU for xdg-dbus-proxy (LP: #2142415,
# 0.1.5-1ubuntu0.4) built from the archive source and the attached debdiff,
# installed, then the zbus 6.9 daemon in the Flatpak connecting and typing.
# Push: flatpak-lib.sh flatpak-type.sh myna-desktop field-app.py portal-shot.sh
#       en-sentence.wav 0.4.debdiff reproducer.py. Run with
#       BINS="bin=myna-desktop:myna-desktop" FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086,SC2329 # remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
session_env
fail() { log "FAIL: $*"; FAILED=1; }
FAILED=0
dpkg -l xdg-dbus-proxy | tail -n 1 | cut -c1-90 | tee out/before.txt
repro() { flatpak run --filesystem=$HOME/lab:ro --command=python3 org.gnome.Platform//50 $HOME/lab/reproducer.py 2>&1 | tail -n 4; }
log "reproducer with the archive package: $(repro | tr '\n' ' ')"
sudo sed -i 's/^Types: deb$/Types: deb deb-src/' /etc/apt/sources.list.d/ubuntu.sources
{ sudo apt-get update -q && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q dpkg-dev devscripts 2>/dev/null; } > out/apt1.log 2>&1
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q dpkg-dev devscripts build-essential >> out/apt1.log 2>&1
mkdir -p ~/build && cd ~/build || exit 1
V=$(dpkg-query -W -f='${Version}' xdg-dbus-proxy)
apt-get source -q xdg-dbus-proxy="$V" > ~/lab/out/source.log 2>&1 || fail "no source for $V"
sudo DEBIAN_FRONTEND=noninteractive apt-get build-dep -y -q xdg-dbus-proxy > ~/lab/out/builddep.log 2>&1 || fail "build-dep"
cd xdg-dbus-proxy-0.1.5 || exit 1
patch -p1 < ~/lab/0.4.debdiff > ~/lab/out/patch.log 2>&1 || fail "debdiff does not apply: $(tail -n 3 ~/lab/out/patch.log)"
dpkg-buildpackage -us -uc -b > ~/lab/out/build.log 2>&1 || fail "build failed: $(tail -n 5 ~/lab/out/build.log | tr '\n' ' ')"
ls ~/build/*.deb | tee ~/lab/out/debs.txt
sudo dpkg -i ~/build/xdg-dbus-proxy_*ubuntu0.4_amd64.deb > ~/lab/out/install.log 2>&1 || fail "install"
dpkg -l xdg-dbus-proxy | tail -n 1 | cut -c1-90 | tee ~/lab/out/after.txt
cd ~/lab || exit 1
log "reproducer with 0.1.5-1ubuntu0.4: $(repro | tr '\n' ' ')"
bash ./flatpak-type.sh > out/type.log 2>&1
log "typing probe exit $?: $(grep 'FIELD AFTER\|FAIL' out/type.log | tr '\n' ' ' | cut -c1-300)"
log "done$([ "$FAILED" = 0 ] || echo ", with failures")"
exit "$FAILED"
