#!/usr/bin/env bash
# Runs as root in the lane's copy of `rig` (native/run.sh --debs): take snapd
# off the machine, then install the native packages from /root/debs with apt,
# which brings their dependencies from the archive. No tree, no binaries, no uv:
# what a person gets from the packages is what the suites see.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt=(apt-get -o DPkg::Lock::Timeout=600 -o Acquire::Retries=5 -q)
if [ -n "${APT_PROXY:-}" ]; then
    printf 'Acquire::http::Proxy "%s";\n' "$APT_PROXY" > /etc/apt/apt.conf.d/99e2e-proxy
fi

systemctl stop snapd.socket snapd.service 2>/dev/null || true
"${apt[@]}" purge -y snapd
"${apt[@]}" update
# The suite's own tool, not Myna's: a backtrace when Settings logs a critical.
"${apt[@]}" install --no-install-recommends -y gdb
# myna-config recommends snapd, which a snapless machine does not take: install
# the packages without Recommends, and the recommended pieces the desktop needs.
"${apt[@]}" install --no-install-recommends -y /root/debs/*.deb ibus im-config gstreamer1.0-plugins-good
rm -f /etc/apt/apt.conf.d/99e2e-proxy

! command -v snap >/dev/null || { echo "snap is on the machine" >&2; exit 1; }
[ ! -e /var/lib/snapd ] || { echo "snapd's state is on the machine" >&2; exit 1; }
! dpkg-query -W -f='${Status}' snapd 2>/dev/null | grep -q 'install ok installed' || { echo "snapd came back" >&2; exit 1; }
missing=$(for f in /usr/bin/myna* /usr/libexec/myna-config/*; do ldd "$f" 2>&1 | grep "not found" | sed "s|^|$f: |" || true; done)
[ -z "$missing" ] || { echo "$missing" >&2; exit 1; }
dpkg -l 'myna*' | tail -n +6
rm -rf /root/debs
