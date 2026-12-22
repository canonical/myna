#!/bin/bash
# Lab probe (GNOME on Xorg): a caption box stays above a fullscreen window.
# Mutter unredirects a fullscreen window on Xorg and draws it straight to
# the screen, over the shell's chrome, unless the extension holds
# compositing while a box shows (mutterCompat.holdUnredirect). The screen is
# read with an X root grab, not the screenshot portal, which repaints the
# stage and shows chrome over an unredirected window anyway.
#
# Two runs of the same scene: the extension as shipped (the box must show)
# and with the hold removed. The lab VM has no GPU and Mutter does not
# unredirect there: the box shows both times, so the second run is a note,
# not a verdict. On a machine that unredirects, the second share is ~0.
# Push `tar -C extensions -cf myna-shell.tar myna-shell`, fake-daemon.py,
# atspi-labels.py and fullscreen-blue.py.
cd ~/lab || exit 1
mkdir -p out
uuid=myna-shell@canonical.com
dir=$HOME/.local/share/gnome-shell/extensions

relogin() {
    old=$(pgrep -u ubuntu -x gnome-shell)
    sudo systemctl stop gdm3
    for _ in $(seq 60); do
        loginctl list-sessions --no-legend | awk '$3 == "ubuntu" {print $1}' |
            while read -r s; do loginctl show-session "$s" -p Class --value; done | grep -qx user || break
        sleep 1
    done
    sudo systemctl start gdm3
    for _ in $(seq 60); do
        new=$(pgrep -u ubuntu -x gnome-shell)
        [ -n "$new" ] && [ "$new" != "$old" ] && break
        sleep 2
    done
    for _ in $(seq 60); do gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.freedesktop.DBus.Peer.Ping >/dev/null 2>&1 && break; sleep 2; done
    sleep 15
}

install_ext() { # unfixed?
    rm -rf "${dir:?}/$uuid"; mkdir -p "$dir"
    tar -xf myna-shell.tar -C "$dir" && mv "$dir/myna-shell" "$dir/$uuid"
    if [ -n "$1" ]; then
        sed -i '/^export function holdUnredirect/a\    return;' "$dir/$uuid/mutterCompat.js"
        grep -A1 "^export function holdUnredirect" "$dir/$uuid/mutterCompat.js" | grep -q "return;" || { echo "no hold to remove"; exit 3; }
        grep -A2 "^export function holdUnredirect" "$dir/$uuid/mutterCompat.js" >&2
    fi
}

scene() { # name: what a root grab shows with a fullscreen window and a box
    export DISPLAY=:0
    XAUTHORITY=/run/user/$(id -u)/gdm/Xauthority
    export XAUTHORITY
    echo "session type: $(loginctl show-session "$(loginctl list-sessions --no-legend | awk '$3=="ubuntu"{print $1; exit}')" -p Type --value)" >&2
    systemctl --user stop snap.myna.myna.service 2>/dev/null
    python3 fake-daemon.py > out/daemon-"$1".log 2>&1 &
    daemon=$!
    for _ in $(seq 50); do gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Say && break; sleep 0.1; done
    gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Set \
        '{"captions":[{"id":"a","name":"Talk A","source":"Firefox","stream":"video","status":"listening","text":"Words of the first.","stable":19,"playing":true,"overlay":true,"turns":[]}]}' >/dev/null
    # The shell starts in the Activities overview, where nothing is fullscreen.
    gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1
    xdotool key Escape
    sleep 2
    python3 fullscreen-blue.py > out/fullscreen-"$1".log 2>&1 &
    full=$!
    for _ in $(seq 40); do xdotool search --onlyvisible --name '^blue$' >/dev/null 2>&1 && break; sleep 0.25; done
    sleep 6
    xprop -id "$(xdotool search --onlyvisible --name '^blue$' | head -1)" _NET_WM_STATE > "out/state-$1.txt" 2>&1
    echo "window state: $(cat "out/state-$1.txt")" >&2
    import -window root "out/$1.png" 2>out/import-"$1".log || xwd -root -silent -display :0 | convert xwd:- "out/$1.png"
    # Share of pixels that are not the window's solid blue: the box and its words.
    python3 - "out/$1.png" > out/share-"$1".txt <<'PY'
import sys
import gi
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf
pb = GdkPixbuf.Pixbuf.new_from_file(sys.argv[1])
px, n, rs, ch = pb.get_pixels(), pb.get_n_channels(), pb.get_rowstride(), 0
w, h = pb.get_width(), pb.get_height()
other = sum(1 for y in range(0, h, 2) for x in range(0, w, 2)
            if tuple(px[y * rs + x * n:y * rs + x * n + 3]) != (0, 0, 255))
print(f"{100 * other / ((w // 2) * (h // 2)):.2f}")
PY
    kill $full $daemon 2>/dev/null
    cat out/share-"$1".txt
}

sudo sed -i 's/^#\?WaylandEnable=.*/WaylandEnable=false/' /etc/gdm3/custom.conf
grep -q "^WaylandEnable=false" /etc/gdm3/custom.conf || sudo sed -i 's/^\[daemon\]/[daemon]\nWaylandEnable=false/' /etc/gdm3/custom.conf
gsettings set org.gnome.shell disable-user-extensions false
gsettings set org.gnome.shell enabled-extensions "['$uuid']"
FAIL=0
install_ext ""
relogin
shipped=$(scene shipped)
install_ext 1
relogin
removed=$(scene removed)
echo "non-blue share, shipped: $shipped %, hold removed: $removed %"
if [ "$(echo "$shipped > 0.3" | bc)" = 1 ]; then echo "PASS: the box shows over the fullscreen window as shipped"; else echo "FAIL: no box over the fullscreen window as shipped"; FAIL=1; fi
if [ "$(echo "$removed < 0.1" | bc)" = 1 ]; then echo "PASS: without the hold the window covers the box"; else echo "NOTE: the box shows without the hold too: this VM does not unredirect"; fi
exit $FAIL
