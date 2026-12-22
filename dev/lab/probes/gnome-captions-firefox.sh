#!/bin/bash
# Lab probe (GNOME): the captions box over a real Firefox playing a local clip
# fullscreen, and the draft bubble and HUD pill beside the box.
#   A. the rig's confined snap daemon, Parakeet, and Firefox (kiosk, so
#      fullscreen) playing clip.mp4 through a null sink: the setup's words
#      show in the box over the video (shots kept, words read off the shell)
#   B. the stand-in daemon with the same box, a recording pill and a draft of
#      each length: neither the pill nor the draft is under the box
# Push, with --snapshot rig: graphs-edit.py portal-shot.sh atspi-labels.py
# desktop-lib.sh fake-daemon.py clip.mp4 (a video with speech), and the
# extension's files and metadata.json.
cd ~/lab || exit 1
mkdir -p out
# The rig's myna is older than main's: take what main publishes. Not the
# backends: their components are gigabytes.
# shellcheck disable=SC2024 # the log is the user's
sudo snap refresh myna --channel=latest/edge/main > out/refresh-myna.log 2>&1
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

if [ "$LAB_DESKTOP" != gnome ]; then
    pkill -x myna-hud-host; pkill -x myna-hud; pkill -x myna-captions; sleep 1
    MYNA_HUD_BINARY=$PWD/myna-hud MYNA_CAPTIONS_BINARY=$PWD/myna-captions ./myna-hud-host > out/host.log 2>&1 &
fi

if [ "$LAB_DESKTOP" = gnome ]; then
    gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Extensions.GetExtensionInfo myna-shell@canonical.com > out/extension.txt 2>&1
    journalctl --user -b --no-pager -o cat | grep -i "myna-shell\|JS ERROR" > out/shell.log
fi


# Firefox is a snap; the rig may not have it.
snap list firefox >/dev/null 2>&1 || sudo snap install firefox 2>&1 | tee out/firefox-install.log
snap list firefox > out/firefox.txt 2>&1
wpctl set-default "$(pw-dump | jq -r '.[] | select(.info.props["node.name"] == "myna_test_sink") | .id')" 2>/dev/null
systemd-run --user --quiet --collect --unit=ffplay firefox --kiosk "file://$PWD/clip.mp4"
sleep 25
shot 0-firefox
expect "Firefox's own stream has words in the setup" soon 120 has_words
expect "the captions show" soon 20 shown
sleep 3; shot 1-box-over-firefox
text=$(captions | jq -r '.captions[] | select(.id == "cap-tt") | .text' | head -c 20)
expect "the box has words to show" test -n "$text"
expect "the shell shows the words" bash -c "python3 atspi-labels.py gnome-shell | grep -qF -- '${text:0:12}'"
pgrep -ax firefox | head -1 > out/firefox-proc.txt
expect "Firefox is still running" pgrep -x firefox

# B. the stand-in daemon
systemctl --user stop snap.myna.myna.service
sleep 3
python3 fake-daemon.py > out/daemon.log 2>&1 &
for _ in $(seq 50); do gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Say && break; sleep 0.1; done
dm() { gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m "com.canonical.Myna.Dictation.$1" "${@:2}" >/dev/null; }
dm Say 2 "a video"
sleep 4
dm Draft recording "" "" >/dev/null; sleep 5
shot 2-pill
dm Draft recording "Short draft" " here" >/dev/null; sleep 3
shot 3-draft-short
long=$(printf 'the quick brown fox jumps over the lazy dog %.0s' $(seq 12))
dm Draft recording "$long" " the very end" >/dev/null; sleep 3
shot 4-draft-long
dm Draft idle "" "" >/dev/null
systemctl --user stop ffplay
verdict
