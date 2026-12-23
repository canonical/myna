#!/bin/bash
# Lab probe (GNOME only): the shell must survive the captions box taking
# new words every STEP seconds while its font changes every second. Counts
# "GNOME Shell crashed" in the journal. Push myna-shell.tar, fake-daemon.py
# and desktop-lib.sh; STEP defaults to 0.5 and SECS to 120.
cd ~/lab || exit 1
# A file `step` beside the probe (seconds) sets STEP; env does not cross ssh.
[ ! -s step ] || STEP=$(cat step)
STEP=${STEP:-0.5}
SECS=${SECS:-120}
uuid=myna-shell@canonical.com
dir=$HOME/.local/share/gnome-shell/extensions
rm -rf "${dir:?}/$uuid"; mkdir -p "$dir"
tar -xf myna-shell.tar -C "$dir" && mv "$dir/myna-shell" "$dir/$uuid"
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
shell=$(pgrep -u ubuntu -x gnome-shell)
systemctl --user stop snap.myna.myna.service 2>/dev/null
python3 fake-daemon.py > out/daemon.log 2>&1 &
for _ in $(seq 50); do gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Say && break; sleep 0.1; done
D=(gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m)
words="the quick brown fox jumps over the lazy dog and then it said something a little longer each time"
end=$((SECONDS + SECS)); n=0; fonts=("Ubuntu Sans Medium 32" "Ubuntu Sans Medium 20" "Ubuntu Sans Medium 26")
while [ $SECONDS -lt $end ]; do
    n=$((n + 1))
    text="$(echo "$words" | cut -c1-$((20 + n % 80)))"
    "${D[@]}" com.canonical.Myna.Dictation.Set "{\"captions\":[{\"id\":\"a\",\"name\":\"x\",\"source\":\"Firefox\",\"stream\":\"s\",\"status\":\"listening\",\"text\":\"$text $n\",\"stable\":$((n % 40)),\"playing\":true,\"overlay\":true,\"turns\":[]}]}" >/dev/null
    if [ "$SECONDS" != "${last:-}" ]; then
        last=$SECONDS
        "${D[@]}" com.canonical.Myna.Dictation.Look "{\"font\":\"${fonts[n % 3]}\"}" >/dev/null
    fi
    sleep "$STEP"
done
alive=$(pgrep -u ubuntu -x gnome-shell)
crashes=$(journalctl --user -b --no-pager -o cat | grep -c "GNOME Shell crashed")
echo "step $STEP: shell was $shell now ${alive:-gone}, crashes $crashes, updates $n"
[ "$alive" = "$shell" ] && [ "$crashes" = 0 ]
