#!/bin/bash
# Lab probe (KDE): how long the microphone is muted after a press, per sound
# set. A continuous noise bed plays into the virtual microphone, so the audio
# the daemon records is never digital silence unless the daemon replaced it;
# the leading run of zero samples in each saved recording is the mute window.
# Push: flatpak-lib.sh field-app.py uinput-keys.py en-sentence.wav; optionally
# the tree's myna-desktop. Run with FP_PREBUILT=1 FP_GNOME=50.
# shellcheck disable=SC2012,SC2016,SC2086 # remote quoting, word lists
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/flatpak-lib.sh
source ./flatpak-lib.sh
APPID=com.canonical.Myna
DAEMON=com.canonical.Myna.Dictation
OBJ=/com/canonical/Myna/Dictation
TOGGLE="gdbus call --session --dest $DAEMON --object-path $OBJ --method $DAEMON.Toggle"
state() { gdbus call --session --dest $DAEMON --object-path $OBJ --method org.freedesktop.DBus.Properties.Get $DAEMON State 2>/dev/null \
    | sed -E "s/^\(<'?([^'>]*)'?>,\)$/\1/"; }
until_state() { for _ in $(seq "$(( $2 * 10 ))"); do [ "$(state)" = "$1" ] && return 0; sleep 0.1; done; return 1; }

session_env
field_up; clear_field
mic_default || { log "FAIL: no virtual mic"; exit 1; }
if [ -x ./myna-desktop ]; then
    app=$(find ~/.local/share/flatpak/app/$APPID -path '*files/bin' -type d | head -n 1)
    cp ./myna-desktop "$app/myna-desktop" && log "the app's myna-desktop is the pushed one"
fi
store=~/.var/app/$APPID/config/glib-2.0/settings
mkdir -p "$store"
setkey() { printf "[com/canonical/myna/dictation]\nprocessing-history=true\nsound-set='%s'\n" "$1" > "$store/keyfile"; }
setkey tine
flatpak override --user --env=MYNA_DEBUG=1 "$APPID"
gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.StartServiceByName $DAEMON 0 > /dev/null
for _ in $(seq 60); do [ "$(ls $XDG_RUNTIME_DIR/app/$APPID/providers/*/speech.sock 2>/dev/null | wc -l)" -ge 1 ] && break; sleep 1; done
log "daemon up: state=$(state)"
python3 - <<'PY'
import random, struct, wave
random.seed(3)
w = wave.open("noise.wav", "wb")
w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000)
w.writeframes(b"".join(struct.pack("<h", random.randint(-300, 300) or 1) for _ in range(16000 * 30)))
w.close()
PY
( while :; do pw-cat --playback --target myna-e2e-speaker noise.wav; done ) &
NOISE=$!
( while :; do pw-cat --playback --target myna-e2e-speaker en-sentence.wav; done ) &
SPEECH=$!
sleep 2
measure() { # set
    setkey "$1"; sleep 3
    rm -rf "$store/history-audio"
    for n in 1 2 3 4 5 6; do
        sh -c "$TOGGLE" > /dev/null
        until_state recording 20 || log "NOTE: not recording ($n, state $(state))"
        sleep 4
        sh -c "$TOGGLE" > /dev/null
        until_state idle 60 || log "NOTE: not idle ($n, state $(state))"
        sleep 3
        log "$1 cycle $n: $(ls "$store/history-audio" 2>/dev/null | wc -l) recordings"
    done
    python3 - "$1" "$store/history-audio" <<'PY' | tee -a out/steps.log
import glob, os, struct, sys, wave
for f in sorted(glob.glob(sys.argv[2] + "/*.wav")):
    w = wave.open(f)
    n = w.getnframes(); rate = w.getframerate()
    data = struct.unpack("<%dh" % n, w.readframes(n))
    first = next((k for k, x in enumerate(data) if x), n)
    print("MUTE set=%s %s leading_zero_ms=%d total_ms=%d" % (sys.argv[1], os.path.basename(f), first * 1000 // rate, n * 1000 // rate))
PY
}
measure tine
measure dot
kill "$NOISE" "$SPEECH" 2>/dev/null
journalctl --user --no-pager -o cat > out/journal.txt 2>&1
flatpak kill "$APPID" 2>/dev/null
