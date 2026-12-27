#!/bin/bash
# Run as root before npu.sh; job.yaml reboots after it. The amd-npu engine
# needs the amdxdna driver (HWE kernel) and NPU firmware 1.1, which noble has
# only in -proposed (LP: #2170403). Drop the pocket once it reaches -updates.
set -eux
export DEBIAN_FRONTEND=noninteractive
. /etc/os-release
[ "$VERSION_CODENAME" = noble ]
echo "deb http://archive.ubuntu.com/ubuntu noble-proposed main restricted" \
    > /etc/apt/sources.list.d/noble-proposed.list
apt-get update -q
apt-get install -y -q linux-generic-hwe-24.04
apt-get install -y -q -t noble-proposed linux-firmware-amd-misc
update-initramfs -u -k all
# The accel interface needs snapd 2.71.
snap refresh snapd

# The OEM image boots its own -oem kernel after the reboot, though the HWE one
# is newer. Name the HWE kernel as the GRUB default, whatever the image set.
KVER=$(find /boot -maxdepth 1 -name 'vmlinuz-*-generic' -printf '%f\n' | sed 's/^vmlinuz-//' | sort -V | tail -1)
UUID=$(grep -o "gnulinux-advanced-[0-9a-f-]*" /boot/grub/grub.cfg | head -1)
ENTRY=$(grep -o "gnulinux-$KVER-advanced-[0-9a-f-]*" /boot/grub/grub.cfg | head -1)
{ [ -n "$UUID" ] && [ -n "$ENTRY" ]; } || { echo "no grub entry for $KVER" >&2; exit 1; }
mkdir -p /etc/default/grub.d
echo "GRUB_DEFAULT=\"$UUID>$ENTRY\"" > /etc/default/grub.d/zz-myna-npu.cfg
update-grub
set +x
echo "== grub state for the boot, wanted $KVER"
grep -H . /etc/default/grub /etc/default/grub.d/*.cfg || true
grub-editenv list || true
grep -n "menuentry '.*\(generic\|oem\)" /boot/grub/grub.cfg || true
efibootmgr -v || true
