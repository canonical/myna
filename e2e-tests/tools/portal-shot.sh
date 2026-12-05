#!/bin/bash
# Photograph the real GNOME session (shell overlay, panel, dock) through the
# screenshot portal; shot.sh only sees its own Xvfb. Run in the VM as the
# autologin user: portal-shot.sh OUT.png
# The portal asks before the first shot of an app; the permission store is
# told "yes" for the caller (app id "") so nothing blocks.
set -euo pipefail
out=${1:?usage: portal-shot.sh OUT.png}
dir=$HOME/Pictures
mkdir -p "$dir"
rm -f "$dir"/Screenshot*.png
gdbus call --session -d org.freedesktop.impl.portal.PermissionStore \
    -o /org/freedesktop/impl/portal/PermissionStore \
    -m org.freedesktop.impl.portal.PermissionStore.SetPermission \
    screenshot true screenshot "" "['yes']" >/dev/null
gdbus call --session -d org.freedesktop.portal.Desktop -o /org/freedesktop/portal/desktop \
    -m org.freedesktop.portal.Screenshot.Screenshot "" "{'interactive': <false>}" >/dev/null
for _ in $(seq 50); do
    for f in "$dir"/Screenshot*.png; do
        [ -s "$f" ] || continue
        sleep 0.5
        mv "$f" "$out"
        exit 0
    done
    sleep 0.3
done
echo "portal-shot.sh: no screenshot arrived" >&2
exit 1
