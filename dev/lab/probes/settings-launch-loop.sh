#!/bin/bash
# Lab probe: launch Myna Settings over and over, under CPU load, and count
# the GLib criticals it logs (the freed-object one seen once on Xfce). Push
# myna-config and the schema XML; LAUNCHES (default 100) sets the count.
cd ~/lab || exit 1
mkdir -p schemas out && mv ./*.gschema.xml schemas/ || exit 1
unset LD_LIBRARY_PATH
export GDK_BACKEND=x11 GSETTINGS_SCHEMA_DIR=$PWD/schemas
launches=${LAUNCHES:-100}
for _ in 1 2 3; do (while :; do :; done) & done
load=$(jobs -p)
: > out/app.log
for i in $(seq "$launches"); do
    echo "== launch $i" >> out/app.log
    ./myna-config >> out/app.log 2>&1 &
    pid=$!
    timeout 20 xdotool search --sync --onlyvisible --pid "$pid" > /dev/null
    sleep "${HOLD:-1}"
    kill "$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
done
# shellcheck disable=SC2086
kill $load 2>/dev/null
criticals=$(grep -c "CRITICAL\|object_already_finalized" out/app.log)
echo "launches: $launches, criticals: $criticals"
grep -B2 -A4 "CRITICAL\|object_already_finalized" out/app.log | head -40
[ "$criticals" = 0 ]
