#!/bin/bash
# What a lab machine offers a VM workload (the core-desktop QEMU lane, LXD
# e2e): run as root from a checkout, prints facts and installs nothing that
# outlives the job. Nothing here fails the job: the log is the answer.
HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
lab_machine
say() { echo; echo "== $*"; }
say kvm
ls -l /dev/kvm 2>&1
grep -c -E 'vmx|svm' /proc/cpuinfo
lsmod | grep -E '^kvm' || true
id ubuntu
say memory and disk
free -h
df -h / /home /var /tmp 2>&1
lsblk -o NAME,SIZE,TYPE,MOUNTPOINT 2>&1
say network
for u in https://api.snapcraft.io/api/v1/snaps/info/lxd https://ghcr.io/v2/ https://cloud-images.ubuntu.com/ https://images.linuxcontainers.org/; do
    printf '%s ' "$u"
    curl -sS -o /dev/null -m 20 -w '%{http_code} %{speed_download} B/s\n' "$u" 2>&1
done
say snaps
snap version
timeout 600 snap install lxd 2>&1 | tail -3
timeout 600 snap install ubuntu-image --classic 2>&1 | tail -3
timeout 120 lxd init --auto 2>&1 | tail -3
lxc info 2>&1 | grep -i -E 'driver|instance_types|storage' || true
lxc storage list 2>&1
say qemu
if [ "$(uname -m)" = x86_64 ]; then
    apt-get install -y -q qemu-system-x86 2>&1 | tail -1
    qemu-system-x86_64 --version 2>&1 | head -1
    timeout 20 qemu-system-x86_64 -enable-kvm -machine q35 -m 256 -nographic -display none -no-reboot \
        -kernel /boot/vmlinuz -append 'console=ttyS0 panic=-1' 2>&1 | head -5 || true
else
    apt-get install -y -q qemu-system-arm 2>&1 | tail -1
    qemu-system-aarch64 --version 2>&1 | head -1
fi
say finished
exit 0
