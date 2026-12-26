#!/bin/bash
# Lab probe: Stop on a Transcribe job, on the tree's daemon and servers.
#
#   tar -czf "$TMPDIR/myna-src.tar.gz" --exclude=__pycache__ -C server/src myna
#   dev/lab/check.sh --bin myna-desktop,myna-config --probe dev/lab/probes/stop-file.sh \
#     --targets gnome:noble --snapshot rig --files tests/spread/adapter-smoke/fixture.wav,\
#     $TMPDIR/myna-src.tar.gz,e2e-tests/tools/shot.sh,e2e-tests/tools/shot-driver.py,\
#     $(ls client/data/glib-2.0/schemas/*.gschema.xml | paste -sd,)
#
# The rig's snaps stay installed; the tree's myna-desktop, settings schemas and
# server package are bind-mounted over theirs, so the daemon and both speech
# models run as shipped but for the change. A file setup is made in Settings,
# then for Parakeet and for Whisper the 19 minute recording is opened in
# Transcribe and Stop clicked 35 s in. Results in out/: <model>-stop-seconds.txt
# (click to result, whole seconds), <model>-long.txt (the text kept),
# <model>-fileresult.txt, the daemon and server journals and out/shots/.
cd ~/lab || exit 1
mkdir -p schemas && mv ./*.gschema.xml schemas/ || exit 1
unset LD_LIBRARY_PATH
chmod +x myna-desktop myna-config shot.sh

# What Transcribe decodes with; the deb brings it in the suites.
command -v gst-discoverer-1.0 >/dev/null || sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q \
    gstreamer1.0-tools gstreamer1.0-plugins-base-apps gstreamer1.0-plugins-good >/dev/null || exit 1

# The clip repeated: Stop has something to stop.
mkdir -p ~/Music ~/Documents
python3 - <<'PY'
import wave
src = wave.open("fixture.wav")
params, frames = src.getparams(), src.readframes(src.getnframes())
out = wave.open("/home/ubuntu/Music/long.wav", "wb")
out.setparams(params)
for _ in range(40):
    out.writeframes(frames)
out.close()
PY

# The tree's package, schemas and daemon over the rig's snaps.
mkdir -p myna-src && tar -xzf myna-src.tar.gz -C myna-src && chmod -R a+rX ~/lab
for model in myna-parakeet myna-whisper; do
    py=$(readlink -f /snap/$model/current)/lib/python3.12/site-packages/myna
    sudo mount --bind "$PWD/myna-src/myna" "$py" || exit 1
done
# The snap's settings schemas are older than the tree's: compile the tree's over them.
sd=$(readlink -f /snap/myna/current)/usr/share/glib-2.0/schemas
cp -r "$sd" schemas-snap && cp schemas/*.gschema.xml schemas-snap/ && glib-compile-schemas schemas-snap \
    && sudo mount --bind "$PWD/schemas-snap" "$sd" || exit 1
chmod a+rx "$PWD" myna-desktop
sudo mount --bind "$PWD/myna-desktop" "$(readlink -f /snap/myna/current)/bin/myna-desktop" || exit 1

FILE_RESULT='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation FileResult'
BTN='push button'
display=xvfb
[ "$LAB_DESKTOP" != xubuntu ] || display=real
rc=0

one() {
    local model=$1
    echo "== $model"
    sudo snap restart myna-parakeet.server myna-whisper.server >/dev/null
    systemctl --user set-environment MYNA_DEBUG=1
    systemctl --user restart snap.myna.myna.service
    sleep 8
    rm -rf ~/Documents/Myna
    local stop="sh:date +%s.%N > out/$model-clicked.txt; s=\$(date +%s); until $FILE_RESULT | grep -q long; do [ \$((\$(date +%s) - s)) -lt 90 ] || exit 1; sleep 0.25; done; echo \$(( \$(date +%s) - s )) > out/$model-stop-seconds.txt"
    ./shot.sh --display $display --polkit allow \
        waitfor:Diagnostics "tab:Transcribe" \
        "sh:./myna-config /home/ubuntu/Music/long.wav" wait:3 \
        "waitfor:Stop@$BTN" "waitfor:long.wav" wait:35 "shot:out/shots/$model-1-running.png" \
        "click:Stop@$BTN" "shot:out/shots/$model-2-stopping.png" "$stop" \
        "waitfor:Saved to ~/Documents/Myna/long.txt" "shot:out/shots/$model-3-stopped.png" \
        || { echo "FAIL $model: Stop did not settle"; rc=1; }
    journalctl --user -u snap.myna.myna.service --no-pager -n 400 > "out/$model-daemon.log" 2>&1
    sudo journalctl -u snap.myna-parakeet.server.service -u snap.myna-whisper.server.service --no-pager -n 40 2>&1 | tee "out/$model-server.log" >/dev/null
    eval "$FILE_RESULT" > "out/$model-fileresult.txt" 2>&1
    cp ~/Documents/Myna/long.txt "out/$model-long.txt" 2>/dev/null
    echo "$model: stop took $(cat "out/$model-stop-seconds.txt" 2>/dev/null || echo none) s, kept $(wc -w < "out/$model-long.txt") words"
}

# A file setup to run the job through, made as a person does.
./shot.sh --display $display --polkit allow waitfor:Diagnostics "tab:Transcribe" "waitfor:Setups" \
    "click:Add Setup" "waitfor:Start from scratch" "popclick:Start from scratch@$BTN" \
    "waitfor:Delete Setup" "waitfor:The file you transcribe" "shot:out/shots/setup.png" \
    || { echo "FAIL: the file setup was not made"; exit 1; }

one parakeet
# Whisper in Parakeet's place: the setup names no model, so it follows.
sudo snap disconnect myna:backend myna-parakeet:provider
sudo snap connect myna:backend myna-whisper:provider
one whisper
exit $rc
