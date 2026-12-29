#!/bin/bash
# Lab probe (Xfce noble, Flatpak 1.14): the bytes the app's D-Bus client sends
# the session bus proxy, traced from the host with strace following the
# sandbox. Compare two trees (zbus 5.18 vs 6.9) to see what the proxy rejects.
# Push: flatpak-lib.sh myna-desktop. Run with BINS="bin=myna-desktop:myna-desktop"
#       FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086,SC2329 # remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
session_env
chmod +x ./myna-desktop
command -v strace > /dev/null || sudo apt-get install -y -q strace > out/apt-strace.log 2>&1
DAEMON=com.canonical.Myna.Dictation
launch() { flatpak run --filesystem="$HOME/lab:ro" --command="$HOME/lab/myna-desktop" $APPID --spawn-providers /app/engines; }
acquired() { for _ in $(seq 15); do busctl --user --no-pager list --acquired | grep -q $DAEMON && return 0; sleep 1; done; return 1; }
try() { # NAME COMMAND...
    local name=$1; shift
    "$@" > "out/$name.log" 2>&1 &
    acquired && up=yes || up=no
    log "$name: bus name acquired: $up; handshake errors: $(grep -c 'handshake failed' out/$name.log)"
    flatpak kill $APPID 2>/dev/null; sleep 2
}
try a-plain launch
try b-strace-all strace -f -qq -s 600 -e trace=write,sendmsg,sendto,recvmsg,read,connect -o out/strace-all.txt flatpak run --filesystem="$HOME/lab:ro" --command="$HOME/lab/myna-desktop" $APPID --spawn-providers /app/engines
try c-strace-sends strace -f -qq --seccomp-bpf -s 600 -e trace=sendto,sendmsg -o out/strace-sends.txt flatpak run --filesystem="$HOME/lab:ro" --command="$HOME/lab/myna-desktop" $APPID --spawn-providers /app/engines
grep -h -n "AUTH\|NEGOTIATE\|BEGIN\|DATA" out/strace-sends.txt out/strace-all.txt 2>/dev/null | head -60 | cut -c1-200 > out/handshake.txt
log "done"
