#!/bin/bash
# A symbolised core for a gnome-shell crash during an e2e suite, kept in the
# suite's artifacts. Run as root in the VM.
#
#   cores.sh arm          before the suite: systemd-coredump, no core size
#                         limit for the Shell, symbols from debuginfod
#   cores.sh harvest DIR  after it: when the Shell crashed, `coredumpctl
#                         info` (with its backtrace) and the core go to DIR;
#                         a run with no crash does nothing
set -u

debuginfod=${E2E_DEBUGINFOD_URLS:-https://debuginfod.ubuntu.com}
# A core past this many bytes is described, not kept.
keep_max=${E2E_CORE_KEEP_MAX:-314572800}

arm() {
    dpkg -s systemd-coredump >/dev/null 2>&1 \
        || DEBIAN_FRONTEND=noninteractive apt-get install -y -q systemd-coredump >/dev/null 2>&1 \
        || { echo "cores: systemd-coredump is not installable, no core will be kept" >&2; return 0; }
    mkdir -p /etc/systemd/coredump.conf.d /etc/systemd/system/systemd-coredump@.service.d \
        /etc/systemd/user/org.gnome.Shell@.service.d
    printf '[Coredump]\nExternalSizeMax=2G\nProcessSizeMax=2G\n' > /etc/systemd/coredump.conf.d/e2e.conf
    printf '[Service]\nEnvironment=DEBUGINFOD_URLS=%s\n' "$debuginfod" \
        > /etc/systemd/system/systemd-coredump@.service.d/e2e.conf
    printf '[Service]\nLimitCORE=infinity\n' > /etc/systemd/user/org.gnome.Shell@.service.d/e2e.conf
    systemctl daemon-reload
    runuser -u ubuntu -- env XDG_RUNTIME_DIR=/run/user/1000 systemctl --user daemon-reload 2>/dev/null || true
    # A Shell that is already up keeps the limit it started with.
    local pid
    for pid in $(pgrep -x gnome-shell); do prlimit --core=unlimited:unlimited --pid "$pid" || true; done
}

harvest() {
    local dest=$1 list file
    command -v coredumpctl >/dev/null 2>&1 || return 0
    list=$(coredumpctl list --no-pager --no-legend gnome-shell 2>/dev/null) || return 0
    [ -n "$list" ] || return 0
    mkdir -p "$dest"
    printf '%s\n' "$list" > "$dest/coredumpctl-list.txt"
    coredumpctl info --no-pager gnome-shell > "$dest/coredumpctl-info.txt" 2>&1 || true
    for file in /var/lib/systemd/coredump/core.gnome-shell.*; do
        [ -f "$file" ] || continue
        if [ "$(stat -c %s "$file")" -le "$keep_max" ]; then cp "$file" "$dest/"; else
            echo "core $file kept out: $(stat -c %s "$file") bytes" >> "$dest/coredumpctl-list.txt"
        fi
    done
    echo "gnome-shell crashed: see $dest/coredumpctl-info.txt"
}

case "${1:-}" in
    arm) arm ;;
    harvest) [ -n "${2:-}" ] || { echo "usage: $0 harvest DIR" >&2; exit 2; }; harvest "$2" ;;
    *) echo "usage: $0 arm | harvest DIR" >&2; exit 2 ;;
esac
