#!/bin/bash
# Lab probe (--snapshot rig): a model that cannot decode must end a dictation
# as "Transcription failed", never as a silent end with nothing typed. The
# fake backend ends every session with a transcription error; the real daemon
# is toggled with a field focused, and the probe reads what the desktop is
# told: the daemon's State and StatusMessage, and its last error. Push
# myna-desktop, the schema XML, field-app.py and myna-server.tar
# (`tar -C server/src -cf myna-server.tar myna`).
cd ~/lab || exit 1
mkdir -p schemas out
mv ./*.gschema.xml schemas/ && glib-compile-schemas schemas
systemctl --user stop snap.myna.myna.service 2>/dev/null
FIELD=()
if [ "$LAB_DESKTOP" = kde ]; then
    timeout 60 ibus start --type kde-wayland >/dev/null 2>&1; sleep 2
    FIELD=(--qt)
fi
GTK_THEME=Adwaita python3 field-app.py "${FIELD[@]}" out/field.json >out/field.log 2>&1 &
for _ in $(seq 50); do test -s out/field.json && break; sleep 0.2; done
gdbus call --session --dest com.canonical.Myna.E2eField --object-path /com/canonical/Myna/E2eField --method org.freedesktop.Application.ActivateAction focus "[<'plain'>]" "{}" >/dev/null 2>&1
sleep 2
# shellcheck disable=SC2024
python3 -c "import websockets, numpy" 2>/dev/null || sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q python3-websockets python3-numpy >out/apt.log 2>&1
mkdir -p srv && tar -xf myna-server.tar -C srv
PYTHONPATH=$PWD/srv python3 -m myna.server --adapter fake --error "decoder blew up" --socket "$PWD/fake.sock" >out/server.log 2>&1 &
for _ in $(seq 100); do test -S fake.sock && break; sleep 0.2; done
systemd-run --user --unit=lab-daemon --setenv=GSETTINGS_SCHEMA_DIR="$PWD/schemas" \
    --setenv=XDG_DATA_DIRS="$HOME/.local/share:/usr/local/share:/usr/share" \
    "$PWD/myna-desktop" --socket "$PWD/fake.sock" >/dev/null 2>&1
D=(-d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation)
for _ in $(seq 100); do gdbus introspect --session "${D[@]}" 2>/dev/null | grep -q Toggle && break; sleep 0.2; done
prop() { gdbus call --session "${D[@]}" -m org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation "$1"; }
gdbus call --session "${D[@]}" -m com.canonical.Myna.Dictation.Toggle
sleep 3
gdbus call --session "${D[@]}" -m com.canonical.Myna.Dictation.Toggle
for _ in $(seq 50); do prop State | grep -q error && break; sleep 0.2; done
{ echo "State: $(prop State)"; echo "StatusMessage: $(prop StatusMessage)"; echo "LastError: $(prop LastError 2>&1)"; } | tee out/result.txt
echo "field: $(cat out/field.json)"
journalctl --user -u lab-daemon --no-pager -o cat | tail -5
if grep -q "Transcription failed" out/result.txt; then echo "PASS: Transcription failed"; else echo "FAIL: no Transcription failed"; fi
if grep -q '"plain": ""' out/field.json; then echo "PASS: nothing typed"; else echo "FAIL: something typed"; fi
systemctl --user stop lab-daemon
