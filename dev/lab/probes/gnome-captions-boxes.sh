#!/bin/bash
# Lab probe (GNOME only): the caption boxes the extension places for two
# setups playing: both titles are on the shell's accessibility tree, and a
# screenshot is kept. Push myna-shell.tar (`tar -C extensions -cf
# myna-shell.tar myna-shell`), fake-daemon.py, atspi-labels.py and
# portal-shot.sh.
cd ~/lab || exit 1
uuid=myna-shell@canonical.com
dir=$HOME/.local/share/gnome-shell/extensions
rm -rf "${dir:?}/$uuid"; mkdir -p "$dir"
tar -xf myna-shell.tar -C "$dir" && mv "$dir/myna-shell" "$dir/$uuid"
chmod +x portal-shot.sh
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
sleep 20
systemctl --user stop snap.myna.myna.service 2>/dev/null
python3 fake-daemon.py > out/daemon.log 2>&1 &
for _ in $(seq 50); do gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Say && break; sleep 0.1; done
cap() { printf '{"id":"%s","name":"%s","source":"%s","stream":"%s","status":"listening","text":"%s","stable":%s,"playing":true,"overlay":true,"turns":[]}' "$1" "$2" "$3" "$4" "$5" "${#5}"; }
gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Set \
    "{\"captions\":[$(cap a "Talk A" Firefox "first tab" "Words of the first."),$(cap b "Talk B" Mpv "second video" "Words of the second.")]}" >/dev/null
sleep 8
./portal-shot.sh out/1-two-setups.png
FAIL=0
shell_labels=$(python3 atspi-labels.py gnome-shell 2>&1)
for want in "Firefox · first tab" "Mpv · second video" "Words of the first." "Words of the second."; do
    if grep -qF -- "$want" <<<"$shell_labels"; then echo "PASS: the shell shows $want"; else echo "FAIL: the shell shows $want"; FAIL=1; fi
done
[ "$FAIL" = 0 ] || echo "$shell_labels" | head -30
exit $FAIL
