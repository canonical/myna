#!/bin/bash
# Lab probe (GNOME, Xfce): can a Flatpak type into a focused field of the
# host? Builds a one-binary Flatpak around myna-flatpak-probe (the platform
# layer's IBus injector), then runs it with finish-args from nothing upward,
# against the e2e field app, and records which grants make the text land.
# Push: flatpak-lib.sh myna-flatpak-probe field-app.py portal-shot.sh uinput-keys.py.
# Run by flatpak-vm.sh in a VM prepared with flatpak and the runtime.
# shellcheck disable=SC2012,SC2016,SC2086 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.MynaProbe

session_env
field_up

# A. control: the same binary, unsandboxed
chmod +x ./myna-flatpak-probe
./myna-flatpak-probe --wait 1 "native-control" > out/native.log 2>&1
log "native rc=$? field='$(typed)'"
snapshot 1-native-typed

# B. the Flatpak
build_app "$APPID" myna-flatpak-probe myna-flatpak-probe || { log "app build failed, see out/flatpak-setup.log"; exit 1; }
log "flatpak $(flatpak --version), runtime $RUNTIME"

# try NAME FINISH-ARG...: one run, what the sandbox saw and what landed.
try() {
    local name=$1; shift
    clear_field
    flatpak run "$@" --command=sh $APPID -c 'echo HOME=$HOME XDG_CONFIG_HOME=$XDG_CONFIG_HOME; ls -la $HOME/.config/ibus/bus 2>&1 | head -5; echo IBUS_ADDRESS=$IBUS_ADDRESS' > "out/$name.env" 2>&1
    flatpak run "$@" $APPID --wait 1 "flatpak-$name" > "out/$name.log" 2>&1 &
    local pid=$!
    wait $pid
    log "$name (pid $pid) rc=$? field='$(typed)' :: $(tr '\n' ' ' < "out/$name.log")"
    snapshot "2-$name"
}
try none
try config-ibus --filesystem=xdg-config/ibus:ro
try config-cache --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus
try config-cache-net --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus --share=network
try home-config-cache-ro --filesystem=xdg-config/ibus:ro --filesystem=xdg-cache/ibus:ro
log "done"
kill $FIELD 2>/dev/null
