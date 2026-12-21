#!/bin/bash
# Lab probe (dev/lab/check.sh --bin myna-cli:myna --files fake.py,field-app.py):
# `myna dictate --inject` into a focused field of the desktop's own toolkit,
# `myna captions` and `myna speak`, against fake providers and a virtual
# microphone, on the VM's real desktop. Writes what it saw to out/.
cd ~/lab || exit 1
export GSK_RENDERER=cairo
qt=()
if [ "$LAB_DESKTOP" = kde ]; then
    qt=(--qt)
    export DISPLAY=:0
fi
FAILED=0
expect() {
    local what=$1; shift
    if "$@"; then echo "PASS $what"; else echo "FAIL $what"; FAILED=$((FAILED + 1)); fi
}
# shellcheck disable=SC2329  # run through expect
contains() { grep -q -- "$2" <<<"$1"; }

# The input method, as Settings sets it up on Plasma (the other desktops start
# IBus with the session).
if [ "$LAB_DESKTOP" = kde ] && ! pgrep -u "$USER" -x ibus-daemon >/dev/null; then
    ibus start --type kde-wayland >out/ibus-start.log 2>&1
fi
for _ in $(seq 50); do pgrep -u "$USER" -x ibus-daemon >/dev/null && break; sleep 0.2; done
expect "ibus-daemon is running" pgrep -u "$USER" -x ibus-daemon

# A microphone: a loopback off a null sink, published as a real Audio/Source.
pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=lab-speaker
    media.class=Audio/Sink audio.position=[FL FR] node.pause-on-idle=false }' >/dev/null
pw-loopback --capture-props='node.name=lab-mic.input node.passive=true target.object=lab-speaker stream.capture.sink=true' \
    --playback-props='node.name=lab-mic media.class=Audio/Source node.pause-on-idle=false audio.position=[FL FR]' \
    >out/loopback.log 2>&1 &
sleep 2
./myna devices | tee out/devices.txt
expect "the virtual microphone is listed" grep -q lab-mic out/devices.txt

python3 fake.py speech "$PWD/speech.sock" >out/speech.log 2>&1 &
mkdir -p providers/voice
printf 'PROVIDER_ID=fake-voice\nROLE=voice\nUNIX_SOCKET=voice.sock\n' >providers/voice/provider.env
python3 fake.py voice "$PWD/providers/voice/voice.sock" >out/voice.log 2>&1 &
sleep 1

# Captions: committed lines, and the partial guess before the first.
caps=$(./myna captions --socket "$PWD/speech.sock" --target lab-mic --seconds 3 --partial 2>out/captions.err)
echo "$caps" >out/captions.txt
expect "captions print the committed lines" test "$(grep -vc '^~' <<<"$caps")" = 2
expect "captions print a partial guess" contains "$caps" '^~ wor'

# Speak: a WAV from the voice provider.
./myna speak --provider-dir "$PWD/providers" --wav out/said.wav --json "hello there" >out/speak.json 2>out/speak.err
cat out/speak.json
expect "speak wrote a WAV" test "$(head -c4 out/said.wav 2>/dev/null)" = RIFF
expect "speak says how much it wrote" contains "$(cat out/speak.json)" '"samples":11025'
./myna speak --provider-dir "$PWD/providers" "hello there" >out/speak-play.json 2>out/speak-play.err
echo "speak to the output exit=$?" ; cat out/speak-play.err

# Dictate: into the focused field of the desktop's toolkit.
python3 field-app.py "${qt[@]}" "$PWD/field.json" >out/field.log 2>&1 &
focused() { python3 -c 'import json,sys; s=json.load(open("field.json")); sys.exit(0 if s["active"] and s["focus"]=="plain" else 1)' 2>/dev/null; }
for _ in $(seq 100); do focused && break; sleep 0.2; done
expect "the field has focus" focused
python3 -c 'import json; print(json.load(open("field.json")))' | tee out/field-before.json
./myna dictate --inject --socket "$PWD/speech.sock" --target lab-mic --seconds 3 --silence 0 --json >out/dictate.json 2>out/dictate.err
cat out/dictate.json out/dictate.err
sleep 1
python3 -c 'import json; print(json.load(open("field.json")))' | tee out/field-after.json
expect "dictate reports the transcript" contains "$(cat out/dictate.json)" '"transcript":"hello world"'
expect "the field holds the text" contains "$(cat out/field-after.json)" "'plain': 'hello world'"
if [ "$LAB_DESKTOP" = kde ]; then spectacle -b -n -f -o "$PWD/out/field.png" 2>/dev/null; else import -window root out/field.png 2>/dev/null; fi

pkill -x myna-field-app; pkill -f field-app.py; pkill -f fake.py; pkill -x pw-loopback
[ "$FAILED" = 0 ] && echo "probe: all passed" || echo "probe: $FAILED failed"
exit "$FAILED"
