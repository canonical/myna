#!/bin/bash
# What a stuck lab machine is doing, for the log of a run that is about to be
# cut short: processes in uninterruptible sleep, the kernel's blocked tasks,
# the GPU and snapd's last change. Run as root; every call is bounded because
# the thing being looked at may be what hangs.
echo "stall dump $(date -Is) on $(hostname), up $(uptime -p)"
echo "--- processes in D state (wchan) and the oldest 40 others"
ps -eo pid,ppid,user,stat,wchan:30,etime,args --sort=start_time | awk 'NR == 1 || $4 ~ /^D/'
ps -eo pid,ppid,user,stat,wchan:30,etime,args --sort=start_time | head -n 40
echo "--- kernel blocked tasks (sysrq w), then dmesg"
echo w >/proc/sysrq-trigger 2>&1 || echo "no sysrq"
timeout 20 dmesg | tail -n 150
echo "--- nvidia-smi"
timeout 20 nvidia-smi 2>&1 || echo "nvidia-smi rc $?"
echo "--- snap changes"
timeout 30 snap changes 2>&1 | tail -n 8
change=$(timeout 30 snap changes 2>/dev/null | awk 'NR > 1 {id = $1} END {print id}')
[ -z "$change" ] || timeout 30 snap tasks "$change" 2>&1 | tail -n 40
echo "--- snapd and the myna services"
timeout 30 journalctl -u snapd --no-pager -n 60 2>&1
timeout 30 snap list 2>&1
