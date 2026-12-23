#!/bin/bash
# Lab probe: Stop's commit against a Whisper server that is decoding, on 2
# cores, with asyncio debug on so the journal names any step that blocks the
# event loop. Push: myna-src.tar.gz (the tree's server package) fixture.wav
# stop-handoff.py py-spy (the binary from the py-spy wheel). Results: out/handoff.txt, out/slow-steps.txt.
cd ~/lab || exit 1
mkdir -p out myna-src && tar -xzf myna-src.tar.gz -C myna-src && chmod -R a+rX ~/lab
py=$(readlink -f /snap/myna-whisper/current)/lib/python3.12/site-packages/myna
sudo mount --bind "$PWD/myna-src/myna" "$py" || exit 1
python3 - <<'PY'
import wave
src = wave.open("fixture.wav")
params, frames = src.getparams(), src.readframes(src.getnframes())
out = wave.open("long.wav", "wb")
out.setparams(params)
out.writeframes(frames * 4)
out.close()
PY
unit=snap.myna-whisper.server.service
drop=/etc/systemd/system/$unit.d
sudo mkdir -p $drop
sudo snap disconnect myna:backend myna-parakeet:provider 2>/dev/null
sudo snap connect myna:backend myna-whisper:provider 2>/dev/null
printf '[Service]\nCPUAffinity=0 1\nEnvironment=PYTHONASYNCIODEBUG=1\n' | sudo tee $drop/x.conf >/dev/null
sudo systemctl daemon-reload
sudo snap restart myna-whisper.server >/dev/null
sleep 10
sock=/var/snap/myna-whisper/common/share/provider/myna.sock
snap=$(readlink -f /snap/myna-whisper/current)
export PYTHONPATH="$PWD/myna-src:$snap/lib/python3.12/site-packages"
spy() { sudo ./py-spy "$@"; }
pid=$(sudo ss -xlnp 2>/dev/null | grep "$sock" | grep -o 'pid=[0-9]*' | head -1 | cut -d= -f2)
echo "server pid $pid" | tee -a out/handoff.txt
for n in 1 2 3; do
    # Dump the server's stacks, native frames too, 9 s into the decode.
    ( sleep 7; spy dump --pid "$pid" > "out/dump-$n-a.txt" 2>&1
      sleep 4; spy dump --pid "$pid" > "out/dump-$n-b.txt" 2>&1 ) &
    echo "run$n: $(taskset -c 2 python3 stop-handoff.py "$sock" long.wav 12 2>&1 | tail -3)" | tee -a out/handoff.txt
    wait
done
( sleep 3; spy record --idle --gil -d 20 -f raw -o out/record.txt --pid "$pid" > out/record.log 2>&1 ) &
echo "record: $(taskset -c 2 python3 stop-handoff.py "$sock" long.wav 12 2>&1 | tail -3)" | tee -a out/handoff.txt
wait
sudo journalctl -u $unit --no-pager 2>&1 | grep -E "took [0-9.]+ seconds|Executing" | tee out/slow-steps.txt
sudo rm -rf $drop; sudo systemctl daemon-reload
