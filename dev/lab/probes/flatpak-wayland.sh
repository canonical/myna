#!/bin/bash
# Lab probe (KDE, GNOME): which Wayland globals does a Flatpak get, against the
# session's own? The HUD host needs the layer-shell global: does the sandbox
# hide it from a client? Push: flatpak-lib.sh wl-globals.
# shellcheck disable=SC2012,SC2016,SC2086 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.MynaWayland
session_env
chmod +x ./wl-globals
./wl-globals | sort > out/native-globals.txt
log "native: $(wc -l < out/native-globals.txt) globals, layer-shell: $(grep -c layer_shell out/native-globals.txt), $(flatpak --version)"
build_app "$APPID" wl-globals wl-globals || { log "app build failed"; exit 1; }
flatpak run --socket=wayland "$APPID" | sort > out/flatpak-globals.txt 2> out/flatpak-globals.err
log "flatpak: $(wc -l < out/flatpak-globals.txt) globals, layer-shell: $(grep -c layer_shell out/flatpak-globals.txt)"
diff out/native-globals.txt out/flatpak-globals.txt > out/globals.diff
log "hidden from the sandbox: $(grep '^<' out/globals.diff | cut -d' ' -f2 | tr '\n' ' ')"
log "done"
