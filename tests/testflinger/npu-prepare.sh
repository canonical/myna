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
