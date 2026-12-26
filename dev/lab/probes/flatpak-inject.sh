#!/bin/bash
# Lab probe (GNOME, Xfce): can a Flatpak type into a focused field of the
# host? Builds a one-binary Flatpak around myna-flatpak-probe (the platform
# layer's IBus injector), then runs it with finish-args from nothing upward,
# against the e2e field app, and records which grants make the text land.
# Push: myna-flatpak-probe field-app.py portal-shot.sh uinput-keys.py.
# Needs the VM to reach flathub for the runtime (a fetch, not a publication).
cd ~/lab || exit 1
mkdir -p out
APPID=com.canonical.MynaProbe
STATE=$PWD/out/field.json
log() { echo "[$(date +%T)] $*" | tee -a out/steps.log; }

snapshot() { ./portal-shot.sh "$PWD/out/$1.png" >/dev/null 2>&1 || import -window root "out/$1.png" 2>/dev/null; }
typed() { jq -r .plain "$STATE" 2>/dev/null; }
clear_field() {
    gdbus call --session -d com.canonical.Myna.E2eField -o /com/canonical/Myna/E2eField \
        -m org.freedesktop.Application.ActivateAction clear '[]' '{}' >/dev/null
    gdbus call --session -d com.canonical.Myna.E2eField -o /com/canonical/Myna/E2eField \
        -m org.freedesktop.Application.ActivateAction focus '[<"plain">]' '{}' >/dev/null
    sleep 1
}

# The session's input-method environment, as the e2e suites read it.
while IFS= read -r line; do
    case $line in
        WAYLAND_DISPLAY=*|DISPLAY=*|XAUTHORITY=*|XDG_CURRENT_DESKTOP=*|XDG_SESSION_TYPE=*|GTK_IM_MODULE=*|QT_IM_MODULE=*|XMODIFIERS=*|XDG_DATA_DIRS=*)
            export "${line?}" ;;
    esac
done < <(systemctl --user show-environment)
# A fresh GNOME session shows the Activities overview, which takes every key.
if [ "$LAB_DESKTOP" = gnome ]; then
    mkfifo keys.fifo
    sudo setsid python3 uinput-keys.py keys.fifo > out/uinput.log 2>&1 < /dev/null &
    for _ in $(seq 100); do grep -qx ready out/uinput.log 2>/dev/null && break; sleep 0.1; done
    timeout 5 sh -c 'echo escape > keys.fifo'
    sleep 1
fi
log "desktop=$LAB_DESKTOP uid=$(id -u) ibus=$(pgrep -x ibus-daemon | tr '\n' ' ')"
{ echo "IBUS_ADDRESS=$IBUS_ADDRESS"; ls -la ~/.config/ibus/bus; cat ~/.config/ibus/bus/*; ibus version; flatpak --version; } > out/host.txt 2>&1
# The bare Xubuntu image has no GTK4 bindings; the rig snapshot does.
python3 -c "import gi; gi.require_version('Gtk', '4.0')" 2>/dev/null \
    || sudo apt-get install -y -q gir1.2-gtk-4.0 > out/apt-gtk4.log 2>&1
GTK_THEME=Adwaita python3 field-app.py "$STATE" > out/field-app.log 2>&1 &
FIELD=$!
log "field app pid $FIELD"
for _ in $(seq 40); do [ -s "$STATE" ] && break; sleep 0.5; done
clear_field
log "field focus=$(jq -r .focus "$STATE") active=$(jq -r .active "$STATE")"
snapshot 0-field-empty

# A. control: the same binary, unsandboxed
chmod +x ./myna-flatpak-probe
./myna-flatpak-probe --wait 1 "native-control" > out/native.log 2>&1
log "native rc=$? field='$(typed)'"
snapshot 1-native-typed

# B. the Flatpak
if ! command -v flatpak >/dev/null; then
    sudo apt-get install -y -q flatpak > out/apt-flatpak.log 2>&1 || { log "apt flatpak failed"; exit 1; }
fi
log "flatpak $(flatpak --version)"
flatpak --user remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo >> out/flatpak-setup.log 2>&1
timeout 600 flatpak --user install -y --noninteractive flathub org.freedesktop.Platform//24.08 >> out/flatpak-setup.log 2>&1 \
    || { log "runtime install failed, see out/flatpak-setup.log"; exit 1; }
log "runtime installed"
rm -rf app repo
mkdir -p app/files/bin
cp myna-flatpak-probe app/files/bin/
cat > app/metadata <<M
[Application]
name=$APPID
runtime=org.freedesktop.Platform/x86_64/24.08
sdk=org.freedesktop.Sdk/x86_64/24.08
command=myna-flatpak-probe
M
flatpak build-finish app >> out/flatpak-setup.log 2>&1
flatpak build-export repo app >> out/flatpak-setup.log 2>&1
flatpak --user remote-add --if-not-exists --no-gpg-verify local "file://$PWD/repo" >> out/flatpak-setup.log 2>&1
flatpak --user install -y --noninteractive local $APPID >> out/flatpak-setup.log 2>&1 || { log "app install failed"; exit 1; }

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
