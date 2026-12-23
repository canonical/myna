#!/bin/bash
# Lab probe (GNOME): captions-overlay's step 4 on the rig's real daemon, not
# the fake one: Firefox's stream captioned by Parakeet at a 0.5 s cadence,
# the font changed under it three times with screenshots between, repeated
# ROUNDS times (a file `rounds` beside the probe). The Shell must not crash;
# a crash leaves its symbolised core in out/cores (cores.sh). Push, with
# --snapshot rig: graphs-edit.py cork-player.py portal-shot.sh atspi-labels.py
# desktop-lib.sh cores.sh fixture.wav and the extension's files.
# shellcheck disable=SC2024 # the logs are the user's
cd ~/lab || exit 1
mkdir -p out
# The rig's myna is older than main's: take what main publishes. Not the
# backends: their components are gigabytes.
# shellcheck disable=SC2024 # the log is the user's
sudo snap refresh myna --channel=latest/edge/main > out/refresh-myna.log 2>&1
chmod +x cores.sh; sudo ./cores.sh arm > out/arm.log 2>&1
ROUNDS=$(cat rounds 2>/dev/null || echo 3)
snap list myna myna-parakeet > out/snaps.txt 2>&1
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

expect "an app named Firefox plays and the setup has words" soon 120 has_words
expect "the captions show" soon 20 shown
shell=$(pgrep -u ubuntu -x gnome-shell)
for round in $(seq "$ROUNDS"); do
    for font in "Ubuntu Sans Medium 32" "Ubuntu Sans Medium 20" "Ubuntu Sans Medium 26"; do
        python3 -I graphs-edit.py "$STORE" set captions-font "'$font'" >/dev/null
        shot "r$round-${font##* }-changing"
        sleep 3
        shot "r$round-${font##* }-settled"
    done
    for i in $(seq 12); do shot "r$round-burst-$i"; done
done
now=$(pgrep -u ubuntu -x gnome-shell)
sudo ./cores.sh harvest out/cores > out/harvest.log 2>&1
cat out/harvest.log
expect "the Shell is the same one after $ROUNDS rounds" test "$now" = "$shell"
expect "and logged no crash" test "$(journalctl --user -b --no-pager -o cat | grep -c 'GNOME Shell crashed')" = 0
verdict
