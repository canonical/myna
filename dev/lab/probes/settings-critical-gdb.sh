#!/bin/bash
# Lab probe: launch Myna Settings under gdb, with GLib criticals fatal, over
# and over under CPU load, on a machine that shows the onboarding wizard (a
# `bare` VM has no Myna). The first critical stops the process there and
# the backtrace of every thread is kept in out/. Push myna-config and the
# schema XML; LAUNCHES (default 40) sets the count.
cd ~/lab || exit 1
mkdir -p schemas out && mv ./*.gschema.xml schemas/ || exit 1
# shellcheck disable=SC2024 # the log is the user's
command -v gdb > /dev/null || sudo -n apt-get install -y -qq gdb > out/apt.log 2>&1
unset LD_LIBRARY_PATH
export GDK_BACKEND=x11 GSETTINGS_SCHEMA_DIR=$PWD/schemas G_DEBUG=fatal-criticals G_SLICE=always-malloc MALLOC_PERTURB_=165
launches=${LAUNCHES:-40}
for _ in 1 2 3 4; do (while :; do :; done) & done
load=$(jobs -p)
hits=0
for i in $(seq "$launches"); do
    gdb -batch -ex "set pagination off" -ex run -ex "thread apply all bt 25" \
        --args ./myna-config > "out/run-$i.log" 2>&1 &
    pid=$!
    sleep "${HOLD:-3}"
    # Still running means no critical: end it; gdb reports the exit.
    pkill -x myna-config
    wait "$pid" 2> /dev/null
    if grep -q "SIGTRAP\|SIGABRT\|already_finalized" "out/run-$i.log"; then
        hits=$((hits + 1))
        cp "out/run-$i.log" "out/hit-$i.log"
    fi
    rm -f "out/run-$i.log"
done
# shellcheck disable=SC2086
kill $load 2> /dev/null
echo "launches: $launches, criticals: $hits"
[ "$hits" = 0 ]
