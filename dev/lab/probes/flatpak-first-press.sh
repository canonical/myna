#!/bin/bash
# Lab probe (Xfce, KDE): what a dictation key costs after a real logout and
# login. The first press runs the command a desktop shortcut runs (the
# daemon's Toggle by gdbus; on Xfce a real Super+T on the virtual keyboard,
# bound in xfconf as Settings binds it). The clip starts playing at the press,
# so a daemon that is slow to listen drops the first words. Then a second
# cycle with the daemon warm. Times are seconds from the press.
# Push: flatpak-lib.sh field-app.py uinput-keys.py en-sentence.wav; optionally
#       preload, speech-model, history, headphones and clip-delay (seconds from the first press to the clip).
#       Run with BINS=none FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2024,SC2086 # remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
TOGGLE="gdbus call --session --dest $DAEMON --object-path $OBJ --method $DAEMON.Toggle"
FAILED=0
now() { date +%s.%N; }
owned() { gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.NameHasOwner $DAEMON 2>/dev/null | grep -q true; }
state() { owned || { echo none; return; }
    gdbus call --session --dest $DAEMON --object-path $OBJ --method org.freedesktop.DBus.Properties.Get $DAEMON State 2>/dev/null \
        | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
since() { awk -v a="$(now)" -v b="$T0" 'BEGIN { printf "%.2f", a - b }'; }
until_state() { # STATE LIMIT_S: seconds since T0 when reached, or "never"
    local end
    end=$(awk -v a="$(now)" -v l="$2" 'BEGIN { printf "%.3f", a + l }')
    while awk -v a="$(now)" -v e="$end" 'BEGIN { exit !(a < e) }'; do
        [ "$(state)" = "$1" ] && { since; return; }
        sleep 0.05
    done
    echo never
}
key() { timeout 5 sh -c "echo $1 > keys.fifo"; }

mkfifo keys.fifo
sudo setsid python3 uinput-keys.py keys.fifo > out/uinput.log 2>&1 < /dev/null &
for _ in $(seq 100); do grep -qx ready out/uinput.log 2>/dev/null && break; sleep 0.1; done

# The autostart the portal writes, on a desktop that has one.
session_env
flatpak permission-set background background "$APPID" yes
gdbus call --session --dest $DAEMON --object-path $OBJ --method org.freedesktop.DBus.Properties.Get $DAEMON State > /dev/null 2>&1
flatpak run --command=sh "$APPID" -c '
gdbus call --session --dest org.freedesktop.portal.Desktop --object-path /org/freedesktop/portal/desktop \
    --method org.freedesktop.portal.Background.RequestBackground "" \
    "{\"reason\": <\"Dictation\">, \"autostart\": <true>, \"background\": <true>, \"commandline\": <[\"myna-desktop\", \"--spawn-providers\", \"/app/engines\"]>}"' > out/background.txt 2>&1
sleep 3
log "autostart file: $(ls ~/.config/autostart 2>&1 | tr '\n' ' ')"
flatpak kill "$APPID" 2>/dev/null; sleep 2

if [ "$LAB_DESKTOP" = xubuntu ]; then
    log "logout and login"
    sudo loginctl terminate-user "$USER"; sleep 5
    sudo systemctl restart display-manager
    for _ in $(seq 120); do systemctl --user show-environment 2>/dev/null | grep -qE '^(WAYLAND_DISPLAY|DISPLAY)=' && break; sleep 1; done
    session_env
    sleep 25
    log "after login: daemon owned=$(owned && echo yes || echo no) state=$(state)"
fi
field_up; clear_field
mic_default || { FAILED=1; log "FAIL: no virtual mic"; exit 1; }
if [ "$LAB_DESKTOP" = xubuntu ]; then
    xfconf-query -c xfce4-keyboard-shortcuts -n -t bool -p /commands/custom/override -s true
    xfconf-query -c xfce4-keyboard-shortcuts -n -t string -p '/commands/custom/<Super><Alt>t' -s "$TOGGLE"
    sleep 2
    log "xfconf: $(xfconf-query -c xfce4-keyboard-shortcuts -lv 2>&1 | grep -E 'custom/(override|<Super><Alt>t)' | tr -s ' ' | tr '\n' ';')"
    log "xfsettingsd: $(pgrep -x xfsettingsd | tr '\n' ' ')"
fi
press() { if [ "$LAB_DESKTOP" = xubuntu ]; then key super+alt+t; else sh -c "$TOGGLE" > /dev/null; fi; }

# KDE: the daemon as autostart leaves it, up with its engines, after IBus is the input method.
if [ "$LAB_DESKTOP" = kde ]; then
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.StartServiceByName $DAEMON 0 > /dev/null
    waiting() { local n=$1; shift; for _ in $(seq "$n"); do "$@" && return 0; sleep 1; done; return 1; }
    waiting 60 sh -c "ls $XDG_RUNTIME_DIR/app/$APPID/providers/*/speech.sock 2>/dev/null | wc -l | grep -q '^2$'"
    log "daemon preloaded: state=$(state)"
fi
# The tree's daemon, when one was pushed, in place of the installed app's.
if [ -x ./myna-desktop ]; then
    app=$(find ~/.local/share/flatpak/app/$APPID -path '*files/bin' -type d | head -n 1)
    cp ./myna-desktop "$app/myna-desktop" && log "the app's myna-desktop is the pushed one"
fi
# A pushed server-src.tar: the tree's Python server in place of the engines' copy.
if [ -e ./server-src.tar ]; then
    while read -r pool; do
        root=$(dirname "$(dirname "$(dirname "$pool")")")
        tar -C "$root" -xf ./server-src.tar && log "the tree's server is in $root"
    done < <(find ~/.local/share/flatpak -path '*myna/server/pool.py')
fi
# A pushed file named preload: the engines load their models at start, as --preload does.
if [ -e ./preload ]; then
    find ~/.local/share/flatpak -name 'myna-*.provider' -exec sed -i 's/--share-provider/--preload --share-provider/' {} +
    log "preload: $(grep -rl --include='myna-*.provider' -e '--preload' ~/.local/share/flatpak | wc -l) provider files"
fi
# Pushed files set what Settings would store: speech-model (myna-whisper), history (keep the
# dictations and their audio, copied to out/ at the end).
if [ -e ./speech-model ] || [ -e ./history ]; then
    store=~/.var/app/$APPID/config/glib-2.0/settings
    mkdir -p "$store"
    {
        echo '[com/canonical/myna/dictation]'
        [ -e ./speech-model ] && echo "speech-model='$(cat ./speech-model)'"
        [ -e ./history ] && echo 'processing-history=true'
    } > "$store/keyfile"
    log "settings: $(tr '\n' ' ' < "$store/keyfile")"
fi
# A pushed file named headphones: the default output is a headphone-style sink, as with a
# headset or a worn pair, so the start cue cannot reach the microphone.
if [ -e ./headphones ]; then
    pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=myna-test-headphones media.class=Audio/Sink object.linger=true audio.position=[FL FR] device.icon_name=audio-headphones }' > /dev/null
    sleep 1
    pw-metadata 0 default.audio.sink '{"name":"myna-test-headphones"}' > /dev/null
    log "sink props: $(pw-dump 2>/dev/null | python3 -c 'import json,sys; [print({k: v for k, v in o["info"]["props"].items() if "icon" in k or "form" in k or "device" in k}) for o in json.load(sys.stdin) if o.get("info", {}).get("props", {}).get("node.name") == "myna-test-headphones"]')"
    log "default output: $(pw-metadata 0 default.audio.sink | grep -o 'value:.*')"
fi
# First press: the user speaks half a second after it and stops after the sentence, whatever
# the daemon is doing. Nothing may be lost, however late the model comes.
clear_field
flatpak override --user --env=MYNA_DEBUG=1 "$APPID"
was=$(owned && echo up || echo down)
T0=$(now); press
log "first press at $(date -d @"$T0" +%T.%3N)"
( until_state recording 40 > out/first-recording.txt ) &
( sleep "$(cat ./clip-delay 2>/dev/null || echo 0.5)"; clip_once en-sentence.wav ) &
sleep 7
T1=$(now); press
t_text=never
for _ in $(seq 600); do [ -n "$(typed)" ] && { T0=$T1; t_text=$(since); break; }; sleep 0.1; done
log "first press (daemon $was), spoken at once: stop key -> text ${t_text}s: '$(typed)'"
sleep 2
cycle=second
clear_field
was=$(owned && echo up || echo down)
T0=$(now); attempts=0; t_rec=never
while [ "$attempts" -lt 2 ] && [ "$t_rec" = never ]; do
    attempts=$((attempts + 1)); press
    t_rec=$(until_state recording 40)
done
( sleep 0.5; clip_once en-sentence.wav ) &
sleep 8
T0=$(now); press
t_idle=$(until_state idle 30)
t_text=never
for _ in $(seq 100); do [ -n "$(typed)" ] && { t_text=$(since); break; }; sleep 0.1; done
log "$cycle press (daemon $was): key -> recording ${t_rec}s after $attempts press(es); stop key -> idle ${t_idle}s, -> text ${t_text}s"
log "$cycle press text: '$(typed)'"
sleep 2
sleep 35
log "cold first press (daemon $was): key -> recording $(cat out/first-recording.txt)s"
rss() { ps -eo rss,args | awk '/[m]yna.server/ { n = ($0 ~ /parakeet/) ? "parakeet" : (($0 ~ /whisper/) ? "whisper" : "other"); printf "%s %d MB; ", n, $1 / 1024 }'; }
log "engine memory after the first dictations: $(rss)"
# A pushed file named idle: its seconds of leaving the daemon alone, then a press.
if [ -e ./idle ]; then
    wait_s=$(cat ./idle)
    log "idle for ${wait_s} s"
    sleep "$wait_s"
    log "engine memory after the wait: $(rss)"
    clear_field
    T0=$(now); press
    ( sleep 0.5; clip_once en-sentence.wav ) &
    t_rec=$(until_state recording 40)
    sleep 7
    T0=$(now); press
    t_text=never
    for _ in $(seq 300); do [ -n "$(typed)" ] && { t_text=$(since); break; }; sleep 0.1; done
    log "after ${wait_s} s idle: key -> recording ${t_rec}s; stop -> text ${t_text}s: '$(typed)'"
fi
snapshot first-press
find ~/.var/app/$APPID -name 'history-audio*' -exec cp -r {} out/ \; 2>/dev/null
journalctl --user --no-pager -o cat > out/journal.txt 2>&1
journalctl --user --no-pager -o short-precise 2>&1 | grep -E "audio: capture|ctrl: press|activation|daemon ready" > out/first-frame.txt
flatpak kill "$APPID" 2>/dev/null
log "done$([ "$FAILED" = 0 ] || echo ", with failures")"
exit "$FAILED"
