#!/usr/bin/env bash
# snapshot: installed
# shard: 32
# scratch probe: an idle daemon opens no connection to a provider socket
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

on 'sudo apt-get install -y strace >/dev/null 2>&1; which strace'
on 'sleep 30; ps -eo pid,user,args | grep -E "[m]yna" | cut -c1-160'
PID=$(on 'pgrep -u ubuntu -x myna-desktop | head -1')
echo "daemon pid: $PID"
on "ps -o pid,args -p $PID | cut -c1-200"
START=$(on 'date +%s')
on "sudo timeout 195 strace -f -qq -tt -e trace=connect -p $PID -o /tmp/idle.strace; true" || true
on 'wc -l /tmp/idle.strace; grep -v "/run/user/1000/bus\|AF_NETLINK\|/var/run/nscd" /tmp/idle.strace | cut -c1-220 | head -40'
ALL=$(on 'grep -c "connect(" /tmp/idle.strace' || echo 0)
PROV=$(on 'grep "connect(" /tmp/idle.strace | grep -c "sun_path=.*\(provider\|myna.sock\|share\)"' || echo 0)
echo "connect calls in 195 s idle: all=$ALL provider=$PROV"
on "sudo journalctl --since @$START --no-pager | grep -c 'apparmor=\"DENIED\".*ptrace'" || true
if [ "${PROV:-1}" = 0 ] && [ "${ALL:-0}" -gt 0 ]; then echo "PASS: no provider connection while idle (195 s, $ALL connects in all)"; else echo "FAIL: provider=$PROV all=$ALL"; FAILED=1; fi
exit $FAILED
