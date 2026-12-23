#!/bin/bash
# Lab probe: does a faster-whisper decode in a thread starve the thread that
# ticks beside it, on 2 cores? Push: fixture.wav gil-lag.py. Results:
# out/gil.txt, one line per variant.
cd ~/lab || exit 1
mkdir -p out
python3 - <<'PY'
import wave
src = wave.open("fixture.wav")
params, frames = src.getparams(), src.readframes(src.getnframes())
out = wave.open("long.wav", "wb")
out.setparams(params)
out.writeframes(frames * 4)
out.close()
PY
sudo snap start myna-whisper.server >/dev/null 2>&1
sleep 5
pid=$(sudo ss -xlnp 2>/dev/null | grep whisper | grep -o 'pid=[0-9]*' | head -1 | cut -d= -f2)
model=$(sudo cat "/proc/$pid/cmdline" | tr '\0' '\n' | grep -A1 -x -e --model | tail -1)
echo "model dir: $model" | tee out/gil.txt
sudo snap stop myna-whisper.server >/dev/null 2>&1
snap=$(readlink -f /snap/myna-whisper/current)
export PYTHONPATH="$snap/lib/python3.12/site-packages"
for variant in "0 0" "1 0" "0 1" "1 1" "0 0" "1 0"; do
    # shellcheck disable=SC2086
    taskset -c 0,1 python3 gil-lag.py "$model" long.wav $variant 2>&1 | tail -2 | tee -a out/gil.txt
done
