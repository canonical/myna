#!/usr/bin/env bash
# cpu-sample.sh FILE [PID]: until killed or PID exits, one line a second of
# how the machine's CPUs spent it. run-suite.sh runs it in the VM and on the host for every
# suite, so lost capture can be laid against time a hypervisor took from
# the vCPUs (steal), which no guest-side priority can win back.
#
#   time      wall clock, as the journal's short-precise
#   busy%     user + system time, of all CPUs
#   steal%    time the hypervisor ran something else on our vCPUs
#   psi-ms    CPU pressure: ms some runnable task waited for a CPU
#   load1     the 1-minute load average
#   dirty-mb  memory dirty or under writeback (data a flusher still owes a disk)
#   io-ms     I/O pressure: ms some task waited for a disk
#   rd-kb     KB read from the disk that second
#   wr-kb     KB written to it
#
# A second past 200 ms of pressure adds a line naming the five busiest
# processes over the next 0.2 s. A second in which kswapd scanned 256 pages
# (1 MiB) or more adds `  reclaim: pgscan-kswapd=N mem-ms=M`: pages scanned and
# ms some task waited on memory. The guest is short of RAM; inconclusive.py
# reads it with steal. It is a line of its own, so columns added to the sample
# line cannot clash with it. A line `data-loops:` lists every PipeWire
# data-loop thread (pid/comm, class, priority) whenever that set changes,
# so a capture thread that never ran realtime shows. PID is the runner the
# sampling serves: a runner killed past its traps (SIGKILL) must not leave
# the sampler running for days.
set -u
watch=${2:-}
exec >>"$1" 2>/dev/null
cpus=$(nproc)
stat() { read -r _ user nice system idle iowait irq softirq steal _ < /proc/stat; }
psi() { sed -n 's/^some .*total=//p' /proc/pressure/cpu 2>/dev/null || echo 0; }
scanned() { awk '$1 == "pgscan_kswapd" { print $2; exit }' /proc/vmstat 2>/dev/null || echo 0; }
mempsi() { sed -n 's/^some .*total=//p' /proc/pressure/memory 2>/dev/null || echo 0; }
iopsi() { sed -n 's/^some .*total=//p' /proc/pressure/io 2>/dev/null || echo 0; }
disk() { awk '$3 ~ /^(sd|vd|nvme)[a-z0-9]*$/ && $3 !~ /[0-9]$|p[0-9]+$/ { r += $6; w += $10 } END { print int(r / 2), int(w / 2) }' /proc/diskstats; }
dirty() { awk '/^(Dirty|Writeback):/ { k += $2 } END { print int(k / 1024) }' /proc/meminfo; }
loops() {
    ps -eL -o pid=,cls=,rtprio=,comm= | awk '$4 ~ /data-loop/ {
        f = "/proc/" $1 "/comm"; p = "?"; getline p < f; close(f)
        printf " %s/%s/%s=%s:%s", $1, p, $4, $2, $3 }'
}
p_loops=''
stat; p_busy=$((user + nice + system + irq + softirq)) p_steal=$steal
p_total=$((p_busy + idle + iowait + steal)) p_psi=$(psi) p_scan=$(scanned) p_mem=$(mempsi) p_io=$(iopsi)
read -r p_rd p_wr <<<"$(disk)"
echo "time busy% steal% psi-ms load1 dirty-mb io-ms rd-kb wr-kb ($cpus CPUs)"
while sleep 1; do
    [ -z "$watch" ] || kill -0 "$watch" 2>/dev/null || exit 0
    read -r rd wr <<<"$(disk)"
    stat; busy=$((user + nice + system + irq + softirq))
    total=$((busy + idle + iowait + steal)) now=$(psi) io=$(iopsi)
    span=$((total - p_total)); [ "$span" -gt 0 ] || span=1
    echo "$(date +%T.%6N) $((100 * (busy - p_busy) / span)) $((100 * (steal - p_steal) / span))" \
        "$(((now - p_psi) / 1000)) $(cut -d' ' -f1 /proc/loadavg) $(dirty) $(((io - p_io) / 1000))" \
        "$((rd - p_rd)) $((wr - p_wr))"
    if [ $(((now - p_psi) / 1000)) -gt 200 ]; then
        top -bn2 -d0.2 -w 200 | awk '/^top -/ { n++ } n == 2 && f { printf " %s=%s", $12, $9; if (++k == 5) exit }
            n == 2 && $1 == "PID" { f = 1 }' | sed 's/^/  busiest:/'; echo
    fi
    scan=$(scanned) mem=$(mempsi)
    [ $((scan - p_scan)) -lt 256 ] || echo "  reclaim: pgscan-kswapd=$((scan - p_scan)) mem-ms=$(((mem - p_mem) / 1000))"
    p_scan=$scan p_mem=$mem
    l=$(loops)
    [ "$l" = "$p_loops" ] || echo "  data-loops:${l:- none}"
    p_loops=$l
    p_busy=$busy p_steal=$steal p_total=$total p_psi=$now p_io=$io p_rd=$rd p_wr=$wr
done
