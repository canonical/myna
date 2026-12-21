#!/bin/bash
# Lab probe: on GNOME, the HUD pill is solid with the pointer resting in the
# top-left corner and fades only when the pointer is over it. Push myna-hud,
# fake-daemon.py, pointer.py, portal-shot.sh and myna-shell.tar (the extension
# directory, `tar -C extensions -cf myna-shell.tar myna-shell`).
cd ~/lab || exit 1
uuid=myna-shell@canonical.com
dir=$HOME/.local/share/gnome-shell/extensions
rm -rf "${dir:?}/$uuid"; mkdir -p "$dir"
tar -xf myna-shell.tar -C "$dir" && mv "$dir/myna-shell" "$dir/$uuid"
chmod +x myna-hud portal-shot.sh
systemctl --user set-environment MYNA_HUD_BINARY="$PWD/myna-hud" LD_LIBRARY_PATH="$PWD"
gsettings set org.gnome.shell disable-user-extensions false
gsettings set org.gnome.shell enabled-extensions "['$uuid']"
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
sleep 8
gnome-extensions info "$uuid" | head -6
python3 fake-daemon.py > out/daemon.log 2>&1 &
for _ in $(seq 50); do gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Say && break; sleep 0.1; done
mkfifo m
# shellcheck disable=SC2024
sudo python3 pointer.py "$PWD/m" 1280 800 > out/pointer.log 2>&1 &
sleep 2
echo "move 0 0" > m; sleep 1
draft() { gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Draft "$1" "$2" "$3" >/dev/null; }
draft recording "" ""; sleep 4
./portal-shot.sh out/1-corner.png
for y in 700 740 770; do echo "move 640 $y" > m; sleep 2; ./portal-shot.sh out/2-over-$y.png; done
echo "move 0 0" > m; sleep 2; ./portal-shot.sh out/3-back-corner.png
draft recording "Short words" " here"; sleep 2; ./portal-shot.sh out/4-draft-short.png
long=$(printf 'the quick brown fox jumps over the lazy dog %.0s' $(seq 20))
draft recording "$long" " the very end"; sleep 2; ./portal-shot.sh out/5-draft-long.png
draft idle "" ""
journalctl --user -b --no-pager -o cat | grep -i "myna" | tail -40
