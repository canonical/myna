# shellcheck shell=bash
# Shared by the bench suites (accuracy.sh, npu.sh): sourced as root, with
# HERE set to this directory.

# Describe the machine into out/, which becomes the working directory.
lab_machine() {
    mkdir -p "$HERE/out"
    cd "$HERE/out" || exit 1

    # What this machine is, so a latency change can be told from a hardware one.
    {
        echo "arch: $(dpkg --print-architecture)"
        grep -m1 PRETTY_NAME /etc/os-release
        echo "kernel: $(uname -r)"
        lscpu | grep -m1 'Model name' || true
        echo "cpus: $(nproc)"
        lspci 2>/dev/null | grep -Ei 'vga|3d|display' || true
        nvidia-smi --query-gpu=name,driver_version --format=csv,noheader 2>&1 || true
    } > machine.out
    cat machine.out
}

# lab_machine, then drop leftover Myna snaps and fetch the corpus.
lab_setup() {
    lab_machine

    # A noprovision machine keeps the last run's snaps and their state.
    for s in $(snap list 2>/dev/null | awk '$1 ~ /^myna/ {print $1}'); do
        snap remove --purge "$s"
    done

    # `myna-bench download-corpus --preset fleurs-smoke`, published once: 27 MB
    # instead of the 4.3 GB of per-language archives it is cut from.
    TIER=https://github.com/canonical/myna/releases/download/v0.3.3/fleurs-smoke.tar.gz
    TIER_SHA256=c95c566d9e36ec9f98b61a88b8b8c6dda72fd32cad5910db58f870fa913f7a7b
    curl -fsSL "$TIER" -o fleurs-smoke.tar.gz
    echo "$TIER_SHA256  fleurs-smoke.tar.gz" | sha256sum -c
    tar -xzf fleurs-smoke.tar.gz
}

# Put every cpu on the performance governor and say who holds it there.
lab_governor() {
    # OEM images run a profile daemon that puts powersave back after the
    # fact; the throwaway machine does not need it.
    for u in power-profiles-daemon tuned ondemand cpufrequtils; do
        systemctl disable --now "$u" 2>/dev/null || true
    done
    for g in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do
        [ -e "$g" ] || continue
        echo performance > "$g" || true
    done
    {
        echo "driver: $(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_driver 2>&1)"
        echo "available: $(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_available_governors 2>&1)"
        systemctl list-units --no-legend 'power-profiles*' 'tuned*' 'ondemand*' 'cpufreq*' 2>&1
        grep -H . /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor 2>&1
    } > cpufreq.out
    cat cpufreq.out
    if grep -H . /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor 2>/dev/null | grep -qv ':performance$'; then
        echo "cannot set the performance governor on this machine, see cpufreq.out" >&2
        exit 1
    fi
}

# Performance governor and a built myna-bench in $BENCH.
lab_bench() {
    apt-get install -y -q python3-venv
    "$HERE/../../dev/build-bench.sh"
    # shellcheck disable=SC2034 # the sourcing suite runs it
    BENCH="python3 $HERE/../../myna-bench.pyz"
    # Lab images boot on powersave, which the bench refuses: its numbers are
    # not comparable. Last before the run, since the build takes long enough
    # for a boot-time unit to put powersave back. The machine is throwaway,
    # so nothing is restored.
    lab_governor
}

# No AppArmor denial over the whole run.
lab_denials() {
    # Last, so the window is the whole run: the machine was deployed for it.
    journalctl -b --no-pager > journal.log
    # What the snaps' services said (the providers' language guard, loads, the
    # daemon): job.yaml collects it. A suite that wrote its own keeps it.
    [ -e daemon.log ] || journalctl -b --no-pager -u 'snap.myna*' > daemon.log || true
    python3 -I "$HERE/../lib/apparmor_denials.py" journal.log > apparmor.out || { cat apparmor.out; exit 1; }
    cat apparmor.out
}
