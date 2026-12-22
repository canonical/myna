#!/bin/bash
# Lab probe (GNOME): how soon Orca is ready, by what the session bus shows of it.
cd ~/lab || exit 1
mkdir -p out
command -v orca >/dev/null || { sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq orca >/dev/null; }
# The session's environment, as the e2e suites' session_env hands it over.
while IFS= read -r line; do
    case $line in
        WAYLAND_DISPLAY=*|DISPLAY=*|XAUTHORITY=*|XDG_CURRENT_DESKTOP=*|XDG_SESSION_TYPE=*|XDG_DATA_DIRS=*) export "${line?}" ;;
    esac
done < <(systemctl --user show-environment)
orca --version
t0=$(date +%s.%N)
(setsid orca --replace --debug --debug-file="$PWD/out/orca.log" >out/orca.out 2>&1 </dev/null &)
for i in $(seq 120); do
    t=$(echo "$(date +%s.%N) - $t0" | bc)
    names=$(busctl --user list --no-legend 2>/dev/null | awk '{print $1}' | grep -i orca | tr '\n' ' ')
    printf '%.1fs: proc=%s names=%s\n' "$t" "$(pgrep -u "$(id -u)" -x orca | head -1)" "$names"
    [ -n "$names" ] && [ "$i" -ge 5 ] && break
    sleep 0.5
done
orca --quit >/dev/null 2>&1
grep -a "SPEECH OUTPUT" out/orca.log | head -3
