#!/bin/bash
# Lab probe: the HUD host of a native install never reaches for snapd. Push
# myna-config:myna-hud-host, fake-daemon.py, desktop-lib.sh and hud-stub.sh.
# snapd is stopped and a trap listens where its socket would be (as the
# native settings suite does); the host runs beside a fake daemon that is not
# a snap's for longer than the wait for snapd's notices would take to start,
# and nothing it does may have connected.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
chmod +x hud-stub.sh
cat > snapd-trap.py <<'EOF'
import os, socket, sys
path, log = sys.argv[1], sys.argv[2]
if os.path.exists(path):
    os.unlink(path)
open(sys.argv[3], "w").write(str(os.getpid()))
server = socket.socket(socket.AF_UNIX)
server.bind(path)
os.chmod(path, 0o666)
server.listen(8)
while True:
    conn, _ = server.accept()
    with open(log, "a") as out:
        out.write("connection\n")
    conn.close()
EOF
sudo systemctl stop snapd.socket snapd.service 2>/dev/null
: > out/snapd-trap.log
sudo setsid -f python3 snapd-trap.py /run/snapd.socket "$PWD/out/snapd-trap.log" "$PWD/out/trap.pid" < /dev/null > /dev/null 2>&1
for _ in $(seq 50); do [ -S /run/snapd.socket ] && break; sleep 0.1; done
expect "something listens where snapd's socket would be" test -S /run/snapd.socket
# Whatever else on the image talks to snapd is not the host's doing.
sleep 10
baseline=$(wc -l < out/snapd-trap.log)
echo "connections to the trap in 10 s with no host: $baseline"
XDG_SESSION_ID=$(loginctl show-user "$USER" -p Display --value)
export XDG_SESSION_ID
fake_daemon || exit 1
MYNA_HUD_BINARY=$PWD/hud-stub.sh MYNA_CAPTIONS_BINARY=$PWD/hud-stub.sh setsid ./myna-hud-host > out/host.log 2>&1 &
HOST=$!
host_up() { pgrep -x myna-hud-host >/dev/null && [ "$(pgrep -fc hud-stub.sh)" -ge 1 ]; }
for _ in $(seq 40); do host_up && break; sleep 0.25; done
expect "the host runs its HUD" host_up
sleep 20
connections=$(($(wc -l < out/snapd-trap.log) - baseline))
echo "connections to the trap in 20 s beside the host: $connections"
expect "nothing connected where snapd's socket would be" test "$connections" = 0
kill "$HOST" 2>/dev/null
sudo kill "$(cat out/trap.pid)" 2>/dev/null
verdict
