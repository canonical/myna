#!/bin/bash
# Lab probe (GNOME on Xorg, so noble): a caption box over a fullscreen window.
# Mutter unredirects a fullscreen window on Xorg and draws it straight to the
# screen, over the shell's chrome, unless the extension holds compositing
# while a box shows (1440a821). The proof is a grab of the X root window, not
# the screenshot portal, which paints the shell's stage and draws chrome over
# an unredirected window anyway. A file `red.flag` beside the probe makes the
# extension forget the hold: the box must then be missing, so the grab can
# tell the two apart. Push myna-shell.tar (`tar -C extensions -cf
# myna-shell.tar myna-shell`), fake-daemon.py and fullscreen.py, with
# --snapshot rig, and the flag for the red run.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
uuid=myna-shell@canonical.com
dir=$HOME/.local/share/gnome-shell/extensions
rm -rf "${dir:?}/$uuid"; mkdir -p "$dir" out
tar -xf myna-shell.tar -C "$dir" && mv "$dir/myna-shell" "$dir/$uuid"
if [ -f red.flag ]; then
    sed -i 's/^\(export function holdUnredirect(.*{\)$/\1\n    return;/' "$dir/$uuid/mutterCompat.js"
    grep -A1 '^export function holdUnredirect' "$dir/$uuid/mutterCompat.js" > out/red-patch.txt
fi
# shellcheck disable=SC2024 # the log is the user's
if ! { command -v xwd && command -v convert && command -v xdotool; } >/dev/null; then
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq x11-apps imagemagick xdotool >out/apt.log 2>&1
fi
sudo sed -i 's/^#\?WaylandEnable=.*/WaylandEnable=false/' /etc/gdm3/custom.conf
grep -q '^WaylandEnable=false' /etc/gdm3/custom.conf || sudo sed -i '/^\[daemon\]/a WaylandEnable=false' /etc/gdm3/custom.conf
gsettings set org.gnome.shell disable-user-extensions false
gsettings set org.gnome.shell enabled-extensions "['$uuid']"
old=$(pgrep -u "$USER" -x gnome-shell)
sudo systemctl stop gdm3
for _ in $(seq 60); do
    loginctl list-sessions --no-legend | awk -v u="$USER" '$3 == u {print $1}' |
        while read -r s; do loginctl show-session "$s" -p Class --value; done | grep -qx user || break
    sleep 1
done
sudo systemctl start gdm3
for _ in $(seq 60); do
    new=$(pgrep -u "$USER" -x gnome-shell)
    [ -n "$new" ] && [ "$new" != "$old" ] && break
    sleep 2
done
for _ in $(seq 60); do gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.freedesktop.DBus.Peer.Ping >/dev/null 2>&1 && break; sleep 2; done
sleep 20
sid=$(loginctl list-sessions --no-legend | awk -v u="$USER" '$3 == u {print $1}' | head -1)
loginctl show-session "$sid" -p Type --value > out/session-type.txt
expect "the session is X11" grep -qx x11 out/session-type.txt
systemctl --user stop snap.myna.myna.service 2>/dev/null
python3 fake-daemon.py > out/daemon.log 2>&1 &
for _ in $(seq 50); do gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Say && break; sleep 0.1; done
cap() { printf '{"id":"%s","name":"%s","source":"%s","stream":"%s","status":"listening","text":"%s","stable":%s,"playing":true,"overlay":true,"turns":[]}' "$1" "$2" "$3" "$4" "$5" "${#5}"; }
gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Set \
    "{\"captions\":[$(cap a "Talk A" Firefox "a video" "Words of the first.")]}" >/dev/null
sleep 4
export DISPLAY=:0
XAUTHORITY=$(find "/run/user/$(id -u)" "$HOME" -maxdepth 2 \( -name 'Xauthority' -o -name '.Xauthority' -o -name '.mutter-Xwaylandauth*' \) 2>/dev/null | head -1)
export XAUTHORITY
grab() { xwd -root -silent -out "out/$1.xwd" && convert "out/$1.xwd" -depth 8 "rgb:out/$1.rgb" && convert "out/$1.xwd" "out/$1.png"; }
# The share of the screen that is not the fullscreen window's colour.
share() {
    python3 - "$1" <<'PY'
import sys
data = open(sys.argv[1], "rb").read()
magenta = bytes((255, 0, 255))
n = len(data) // 3
other = sum(1 for i in range(0, len(data), 3) if data[i:i + 3] != magenta)
print(f"{other / n:.4f}")
PY
}
# GNOME starts in the Overview, which would stand in front of the window.
xdotool key Escape; sleep 2
grab 1-before
python3 fullscreen.py > out/fullscreen.log 2>&1 &
sleep 6
# What a video player asks for: to bypass the compositor.
for w in $(xdotool search --onlyvisible --class fullscreen); do
    xprop -id "$w" -f _NET_WM_BYPASS_COMPOSITOR 32c -set _NET_WM_BYPASS_COMPOSITOR 1
done
xdotool key Escape; sleep 3
xwininfo -root -tree > out/tree.txt 2>&1
grab 2-fullscreen
before=$(share out/1-before.rgb); after=$(share out/2-fullscreen.rgb)
echo "not-magenta share before the window: $before; with it fullscreen: $after" | tee out/shares.txt
if [ -f red.flag ]; then
    # Informational: Mutter in a VM on software GL may not unredirect at all
    # (2026-12-22, noble: the box stayed with the hold removed), in which case
    # green proves the box shows but not that the hold is what keeps it.
    if python3 -c "import sys; sys.exit(not float('$after') < 0.002)"; then
        echo "red run: the fullscreen window covers the box, so unredirect happens here and the green run proves the hold"
    else
        echo "red run: the box still shows without the hold, so this VM does not unredirect and the green run cannot tell the hold from its absence"
    fi
else
    expect "green run: the box shows over the fullscreen window" python3 -c "import sys; sys.exit(not float('$after') > 0.004)"
fi
pkill -f fullscreen.py
verdict
