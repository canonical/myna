#!/bin/bash
# Lab probe (--snapshot rig, whose image has the PipeWire microphone): the "Listening" toast on Plasma wears Settings' icon, and goes
# when the daemon is stopped mid-dictation. Push myna-desktop, the schema
# XML, com.canonical.Myna.Config.desktop and .svg, desktop-lib.sh and
# field-app.py and myna-server.tar (`tar -C server/src -cf myna-server.tar myna`),
# and on noble dev/compat/sitecustomize.py.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
[ "$LAB_DESKTOP" = kde ] || { echo "toast.sh: the Listening toast is Plasma-only; skipping on $LAB_DESKTOP"; exit 0; }
mkdir -p schemas ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
mv ./*.gschema.xml schemas/ && glib-compile-schemas schemas
cp com.canonical.Myna.Config.desktop ~/.local/share/applications/
cp com.canonical.Myna.Config.svg ~/.local/share/icons/hicolor/scalable/apps/
kbuildsycoca6 >/dev/null 2>&1
# The rig has the snap daemon, which would own the bus name.
systemctl --user stop snap.myna.myna.service 2>/dev/null
# What Settings runs to make IBus KWin's input method.
timeout 60 ibus start --type kde-wayland >/dev/null 2>&1; sleep 2
GTK_THEME=Adwaita python3 field-app.py --qt out/field.json >out/field.log 2>&1 &
for _ in $(seq 50); do test -s out/field.json && break; sleep 0.2; done
gdbus call --session --dest com.canonical.Myna.E2eField --object-path /com/canonical/Myna/E2eField --method org.freedesktop.Application.ActivateAction focus "[<\"plain\">]" "{}" >/dev/null
sleep 2
# shellcheck disable=SC2024
python3 -c "import websockets, numpy" 2>/dev/null || sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q python3-websockets python3-numpy >out/apt.log 2>&1
mkdir -p srv && tar -xf myna-server.tar -C srv
# Pushed beside it on noble, whose websockets 10.4 the server needs this for: dev/compat/sitecustomize.py.
mkdir -p srv-compat && { mv sitecustomize.py srv-compat/ 2>/dev/null || true; }
pypath=$PWD/srv
python3 -c 'import websockets.asyncio.server' 2>/dev/null || pypath+=:$PWD/srv-compat
PYTHONPATH=$pypath python3 -m myna.server --adapter fake --transcript "hello there" --socket "$PWD/fake.sock" >out/server.log 2>&1 &
for _ in $(seq 100); do test -S fake.sock && break; sleep 0.2; done
wpctl status | sed -n "/Sources/,/Filters/p" >out/sources.log 2>&1; systemctl --user is-active pipewire wireplumber >>out/sources.log 2>&1
systemd-run --user --unit=lab-daemon --setenv=GSETTINGS_SCHEMA_DIR="$PWD/schemas" \
    --setenv=XDG_DATA_DIRS="$HOME/.local/share:/usr/local/share:/usr/share" \
    "$PWD/myna-desktop" --socket "$PWD/fake.sock" >/dev/null 2>&1
for _ in $(seq 100); do
    gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Toggle && break; sleep 0.2
done
dbus-monitor --session "interface='org.freedesktop.Notifications'" >out/notif.log 2>&1 &
gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Toggle
sleep 2; shot 1-toast
systemctl --user stop lab-daemon; sleep 2
shot 2-after-stop
journalctl --user -u lab-daemon --no-pager -o cat | tail -6
cat out/field.json
