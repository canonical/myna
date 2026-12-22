#!/bin/bash
# Lab probe: launch Myna Settings under valgrind memcheck, over and over, on
# a machine that shows the onboarding wizard (a `bare` VM has no Myna), and
# keep every report of a read or write of freed memory in out/. Push
# myna-config and the schema XML; LAUNCHES (default 10) sets the count and
# HOLD (default 20 s: valgrind is slow) how long each launch runs.
cd ~/lab || exit 1
mkdir -p schemas out && mv ./*.gschema.xml schemas/ || exit 1
# shellcheck disable=SC2024 # the log is the user's
command -v valgrind > /dev/null || sudo -n apt-get install -y -qq valgrind > out/apt.log 2>&1
unset LD_LIBRARY_PATH
export GDK_BACKEND=x11 GSETTINGS_SCHEMA_DIR=$PWD/schemas G_SLICE=always-malloc G_DEBUG=gc-friendly
launches=${LAUNCHES:-10}
hits=0
for i in $(seq "$launches"); do
    valgrind --error-exitcode=99 --num-callers=30 ./myna-config > "out/run-$i.log" 2>&1 &
    pid=$!
    sleep "${HOLD:-20}"
    pkill -x memcheck-amd64- 2> /dev/null
    wait "$pid" 2> /dev/null
    if grep -q "Invalid read\|Invalid write\|already_finalized\|CRITICAL" "out/run-$i.log"; then
        hits=$((hits + 1))
        cp "out/run-$i.log" "out/hit-$i.log"
    fi
    rm -f "out/run-$i.log"
done
echo "launches: $launches, hits: $hits"
[ "$hits" = 0 ]
