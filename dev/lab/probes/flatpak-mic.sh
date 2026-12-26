#!/bin/bash
# Lab probe (GNOME, Xfce, KDE): can a Flatpak record from the microphone? The
# VM's virtual mic (myna-e2e-mic, the monitor of myna-e2e-speaker) plays a
# looped speech clip; myna-flatpak-mic records it through the daemon's own
# capture path, unsandboxed (control) and in a Flatpak with finish-args from
# nothing upward. The recordings come back in out/ as WAVs.
# Push: flatpak-lib.sh myna-flatpak-mic en-sentence.wav.
# shellcheck disable=SC2012,SC2016,SC2086 # ls of known names, remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.MynaMic
session_env
log "desktop=$LAB_DESKTOP pipewire=$(pgrep -x pipewire | tr '\n' ' ') wireplumber=$(pgrep -x wireplumber | tr '\n' ' ')"
pw-dump | jq -r '.[] | select(.info.props["node.name"]? | strings | startswith("myna-e2e")) | "\(.id) \(.info.props["node.name"]) \(.info.props["media.class"])"' > out/nodes.txt
cat out/nodes.txt
mic_up en-sentence.wav || exit 1
sleep 1
chmod +x ./myna-flatpak-mic
./myna-flatpak-mic --seconds 3 out/native.wav > out/native.log 2>&1
log "native control rc=$? :: $(cat out/native.log)"

build_app "$APPID" myna-flatpak-mic myna-flatpak-mic || { log "app build failed"; exit 1; }
log "flatpak $(flatpak --version), runtime $RUNTIME"

# try NAME FINISH-ARG...: one recording from inside the sandbox.
try() {
    local name=$1; shift
    flatpak run "$@" --filesystem="$PWD/out" --command=sh "$APPID" -c 'ls -la "$XDG_RUNTIME_DIR" | grep -i -E "pipewire|pulse"; echo XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR' > "out/$name.env" 2>&1
    flatpak run "$@" --filesystem="$PWD/out" "$APPID" --seconds 3 "$PWD/out/$name.wav" > "out/$name.log" 2>&1
    log "$name rc=$? :: $(tr '\n' ' ' < "out/$name.log")"
}
try none
try pipewire-socket --filesystem=xdg-run/pipewire-0
try socket-pipewire --socket=pipewire
try pulseaudio --socket=pulseaudio
log "done"
mic_down
