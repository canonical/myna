#!/bin/bash
# Lab probe: the listening toast on Plasma wears Settings' icon, and goes
# when the daemon is stopped while the toast is up. Push myna-desktop, the
# schema XML, com.canonical.Myna.Config.desktop and com.canonical.Myna.Config.svg
# and desktop-lib.sh.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
mkdir -p schemas ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
mv ./*.gschema.xml schemas/ && glib-compile-schemas schemas
cp com.canonical.Myna.Config.desktop ~/.local/share/applications/
cp com.canonical.Myna.Config.svg ~/.local/share/icons/hicolor/scalable/apps/
kbuildsycoca6 >/dev/null 2>&1
ibus-daemon -drx >/dev/null 2>&1; sleep 2
GSETTINGS_SCHEMA_DIR=$PWD/schemas ./myna-desktop > out/daemon.log 2>&1 & daemon=$!
for _ in $(seq 100); do
    gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Toggle && break; sleep 0.2
done
gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Toggle
sleep 2; shot 1-toast
journalctl --user -b --no-pager -o cat | grep -i "toast" | tail -3
kill -TERM $daemon; wait $daemon 2>/dev/null; sleep 2
shot 2-after-stop
tail -5 out/daemon.log
