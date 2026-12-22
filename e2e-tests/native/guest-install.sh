#!/usr/bin/env bash
# Runs as root in the lane's copy of `rig` (native/run.sh): take snapd off the
# machine, add what the tools need that no Myna package brings yet, and install
# Myna from the tree in /root/src with the binaries in /root/bin.
#
# What the installed programs run (the packages' Depends once they exist):
#   gstreamer1.0-tools, -plugins-base, -plugins-base-apps, -plugins-good
#       myna transcribe decodes a file with gst-discoverer-1.0 and gst-launch-1.0
#   espeak-ng                                          myna-piper phonemizes
#   libgtk4-layer-shell0                               myna-hud's layer surface
# and the install itself needs gettext (msgfmt for the translations), libglib2.0-bin
# (glib-compile-schemas) and uv.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt=(apt-get -o DPkg::Lock::Timeout=600 -o Acquire::Retries=5 -q)
if [ -n "${APT_PROXY:-}" ]; then
    printf 'Acquire::http::Proxy "%s";\n' "$APT_PROXY" > /etc/apt/apt.conf.d/99e2e-proxy
fi

systemctl stop snapd.socket snapd.service 2>/dev/null || true
"${apt[@]}" purge -y snapd
"${apt[@]}" update
"${apt[@]}" install -y gettext libglib2.0-bin gstreamer1.0-tools gstreamer1.0-plugins-base \
    gstreamer1.0-plugins-base-apps gstreamer1.0-plugins-good espeak-ng libgtk4-layer-shell0
# The suite's own tool, not Myna's: a backtrace when Settings logs a critical.
"${apt[@]}" install --no-install-recommends -y gdb
rm -f /etc/apt/apt.conf.d/99e2e-proxy

! command -v snap >/dev/null || { echo "snap is still on the machine" >&2; exit 1; }
[ ! -e /var/lib/snapd ] || { echo "snapd's state is still on the machine" >&2; exit 1; }

cd /root/src
MYNA_VERSION=${MYNA_VERSION:?} BIN_DIR=/root/bin FAMILIES=${E2E_NATIVE_FAMILIES:?} install/install.sh install
# A library an installed program cannot load is the package's missing Depends:
# say which, rather than let a HUD fail in a session.
missing=$(for f in /usr/local/bin/myna* /usr/local/libexec/myna-config/*; do ldd "$f" 2>&1 | grep "not found" | sed "s|^|$f: |" || true; done)
[ -z "$missing" ] || { echo "$missing" >&2; exit 1; }
# What a package's postinst does for every user: the daemon starts with the
# session and each provider's socket listens from login (the provider starts
# on its first connection). `fake`, the scripted test double, stays off.
systemctl --user --global enable myna-desktop.service myna-text.socket myna-piper.socket \
    myna-diarization.socket myna-server@whisper.socket
rm -rf /root/src /root/bin
