#!/bin/bash
# Lab probe: does noise from an app open the captions window? Plays each
# *.wav pushed as noise-*.wav as the app Firefox and logs what the setup says
# and whether the window is up. Derived from captions-turn-off.sh, which see;
# Turn Off, from a real app stream to a daemon restart, on the desktop's own captions window (Plasma, Xfce) or the
# shell extension's box (GNOME). The tree's daemon replaces the snap's, over
# the same store and the snap's Parakeet. Push, with --snapshot rig:
#   myna-desktop myna-captions myna-hud myna-hud-host (not on GNOME),
#   dev-up.sh the schemas, graphs-edit.py cork-player.py portal-shot.sh
#   atspi-press.py desktop-lib.sh fixture.wav, libgtk4-layer-shell.so.0 (the
#   images lack it: without it the HUD and the captions window cannot start
#   and "window=no" says nothing about the product), and on GNOME the
#   extension's files and metadata.json.
cd ~/lab || exit 1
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

# The tree's daemon, as dev/dev-up.sh starts it, in place of the snap's.
mkdir -p tree/dev tree/client/data/glib-2.0/schemas tree/target/debug
mv dev-up.sh tree/dev/ && mv ./*.gschema.xml tree/client/data/glib-2.0/schemas/
# Pushed beside it on noble, whose websockets 10.4 the server needs this for: dev/compat/sitecustomize.py.
mkdir -p tree/dev/compat && { mv sitecustomize.py tree/dev/compat/ 2>/dev/null || true; }
cp myna-desktop tree/target/debug/ && chmod +x tree/dev/dev-up.sh tree/target/debug/myna-desktop
MYNA_DEV_TARGET=$PWD/tree/target tree/dev/dev-up.sh up --no-build --no-config > out/dev-up.log 2>&1 || { cat out/dev-up.log; exit 1; }

CAP='{"id":"cap-tt","name":"Caption a video or call","kind":"captions","preset":"captions-call","source":{"kind":"app","name":"Firefox"},"model":{"provider":"myna-parakeet"},"steps":[],"outputs":[{"sink":{"kind":"captions"}}]}'
OTHER=${CAP//cap-tt/cap-other}; OTHER=${OTHER//Firefox/Chromium}
python3 -I graphs-edit.py "$STORE" add "$CAP" add "$OTHER" set enabled-caption-graphs "['cap-tt','cap-other']" >/dev/null || exit 1

pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna_test_sink media.class=Audio/Sink object.linger=true audio.position=[FL FR] node.description=MynaTestSink }' >/dev/null
player() { systemd-run --user --quiet --collect --unit="$1" python3 "$PWD/cork-player.py" Firefox myna_test_sink "$PWD/fixture.wav"; }

if [ "$LAB_DESKTOP" != gnome ]; then
    pkill -x myna-hud-host; pkill -x myna-hud; pkill -x myna-captions; sleep 1
    MYNA_HUD_BINARY=$PWD/myna-hud MYNA_CAPTIONS_BINARY=$PWD/myna-captions ./myna-hud-host > out/host.log 2>&1 &
    sleep 3
    if grep -q 'error while loading' out/host.log; then
        echo "probe: the host's windows cannot start: $(grep -m1 'error while loading' out/host.log)"
        exit 2
    fi
fi

if [ "$LAB_DESKTOP" = gnome ]; then
    gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Extensions.GetExtensionInfo myna-shell@canonical.com > out/extension.txt 2>&1
    journalctl --user -b --no-pager -o cat | grep -i "myna-shell\|JS ERROR" > out/shell.log
fi

for clip in noise-*.wav; do
    name=${clip%.wav}
    systemd-run --user --quiet --collect --unit="n-$name" python3 "$PWD/cork-player.py" Firefox myna_test_sink "$PWD/$clip"
    : > "out/$name.log"
    for _ in $(seq 30); do
        up=no; wins | grep -qi aptions && up=yes
        echo "$(captions | jq -c '[.captions[] | select(.id == "cap-tt") | .text, .playing]') window=$up" >> "out/$name.log"
        sleep 0.5
    done
    # The last words stay up 5 s after a source stops; the next clip must not
    # start before they are gone, or they read as its own.
    systemctl --user stop "n-$name"; soon 8 gone
    shot "$name"
done
tree/dev/dev-up.sh down >/dev/null 2>&1
echo "done"
