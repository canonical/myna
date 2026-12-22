#!/bin/bash
# Lab probe (GNOME): the installed, confined snap daemon publishes a captions
# setup's words to the shell extension, and no AppArmor denial of Myna's
# snaps is logged while it does. The daemon is the rig's own (confined), not
# the tree's. Push, with --snapshot rig: graphs-edit.py cork-player.py
# portal-shot.sh atspi-labels.py apparmor_denials.py desktop-lib.sh
# fixture.wav, and the extension's files and metadata.json. The denial check
# reads the kernel journal and the user's, from before the login.
cd ~/lab || exit 1
mkdir -p out
# The rig's myna is older than main's: take what main publishes. Not the
# backends: their components are gigabytes.
# shellcheck disable=SC2024 # the log is the user's
sudo snap refresh myna --channel=latest/edge/main > out/refresh-myna.log 2>&1
snap list myna myna-parakeet > out/snaps.txt 2>&1
mark=$(date +"%Y-%m-%d %H:%M:%S")
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
shot() { ./portal-shot.sh "$PWD/out/$1.png" >/dev/null 2>&1; }
STORE=$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile
BUS=(--user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation)
captions() { busctl "${BUS[@]}" Captions 2>/dev/null | jq -r .data; }
has_words() { captions | jq -e '.captions[] | select(.id == "cap-tt" and .text != "")' >/dev/null; }
listed() { captions | jq -e '.captions[] | select(.id == "cap-tt")' >/dev/null; }
enabled() { grep '^enabled-caption-graphs=' "$STORE"; }
soon() { local n=$1; shift; for _ in $(seq "$n"); do "$@" 2>/dev/null && return 0; sleep 1; done; return 1; }
shown() { if [ "$LAB_DESKTOP" = gnome ]; then listed; else wins | grep -qi aptions; fi; }
gone() { ! shown; }

gsettings set org.gnome.desktop.interface toolkit-accessibility true
dbus-send --session --dest=org.a11y.Bus --print-reply /org/a11y/bus org.a11y.Status.SetIsEnabled variant:boolean:true >/dev/null 2>&1

if [ "$LAB_DESKTOP" = gnome ]; then
    ext=$HOME/.local/share/gnome-shell/extensions/myna-shell@canonical.com
    mkdir -p "$ext" && cp ./*.js metadata.json "$ext"/ 2>/dev/null
    rm -f "$ext"/desktop-lib.js
    gsettings set org.gnome.shell disable-user-extensions false
    gsettings set org.gnome.shell enabled-extensions "['myna-shell@canonical.com']"
    old=$(pgrep -u "$USER" -x gnome-shell)
    sudo systemctl stop gdm3
    for _ in $(seq 60); do
        loginctl list-sessions --no-legend | awk -v u="$USER" '$3 == u {print $1}' |
            while read -r s; do loginctl show-session "$s" -p Class --value; done | grep -qx user || break
        sleep 1
    done
    sudo systemctl start gdm3
    for _ in $(seq 90); do
        new=$(pgrep -u "$USER" -x gnome-shell); [ -n "$new" ] && [ "$new" != "$old" ] && break; sleep 2
    done
    soon 90 systemctl --user is-active graphical-session.target >/dev/null
    sleep 12
fi


soon 60 systemctl --user is-active snap.myna.myna.service >/dev/null
CAP='{"id":"cap-tt","name":"Caption a video or call","kind":"captions","preset":"captions-call","source":{"kind":"app","name":"Firefox"},"model":{"provider":"myna-parakeet"},"steps":[],"outputs":[{"sink":{"kind":"captions"}}]}'
OTHER=${CAP//cap-tt/cap-other}; OTHER=${OTHER//Firefox/Chromium}
python3 -I graphs-edit.py "$STORE" add "$CAP" add "$OTHER" set enabled-caption-graphs "['cap-tt','cap-other']" >/dev/null || exit 1

pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null
player() { systemd-run --user --quiet --collect --unit="$1" python3 "$PWD/cork-player.py" Firefox myna_test_sink "$PWD/fixture.wav"; }
player corker

if [ "$LAB_DESKTOP" != gnome ]; then
    pkill -x myna-hud-host; pkill -x myna-hud; pkill -x myna-captions; sleep 1
    MYNA_HUD_BINARY=$PWD/myna-hud MYNA_CAPTIONS_BINARY=$PWD/myna-captions ./myna-hud-host > out/host.log 2>&1 &
fi

if [ "$LAB_DESKTOP" = gnome ]; then
    gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Extensions.GetExtensionInfo myna-shell@canonical.com > out/extension.txt 2>&1
    journalctl --user -b --no-pager -o cat | grep -i "myna-shell\|JS ERROR" > out/shell.log
fi

expect "an app named Firefox plays and the setup has words" soon 90 has_words
expect "the captions show" soon 20 shown
sleep 3; shot 1-shown
text=$(captions | jq -r '.captions[] | select(.id == "cap-tt") | .text' | head -c 20)
labels=$(python3 atspi-labels.py gnome-shell 2>&1)
echo "$labels" > out/shell-labels.txt
expect "the setup has words to show" test -n "$text"
expect "the shell extension shows the setup's words" grep -qF -- "${text:0:12}" out/shell-labels.txt
sleep 5
journalctl -k --since "$mark" --no-pager > out/journal.log 2>&1
journalctl --user --since "$mark" --no-pager >> out/journal.log 2>&1
sudo journalctl --since "$mark" --no-pager 2>/dev/null | grep -i apparmor >> out/journal.log
grep -c 'apparmor="DENIED"' out/journal.log > out/denials-all.txt
expect "no AppArmor denial of Myna's snaps" python3 -I apparmor_denials.py out/journal.log
verdict
