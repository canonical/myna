#!/bin/bash
# Prove an installed Myna under a real systemd user manager: socket-activate
# every provider by connecting to it, start the daemon, reload, restart a
# provider, stop everything. Run it as the user, inside a session, against
# `make install` output (needs the `fake` family: FAMILIES="fake ..."; the
# packages have no venv, they set LIVE_CHECK_PYTHON=/usr/bin/python3).
#
#   install/live-check.sh [PREFIX]
set -euo pipefail

prefix=${1:-/usr/local}
runtime=${XDG_RUNTIME_DIR:?needs a user session}
providers=$runtime/myna/providers
ctl=(systemctl --user)
sockets=(myna-text.socket myna-piper.socket myna-diarization.socket myna-server@fake.socket)
failed=0

say() { printf '%s\n' "$*"; }
ok() { say "ok   $*"; }
fail() { say "FAIL $*"; failed=1; }
check() { # check DESCRIPTION COMMAND...
    local what=$1
    shift
    if "$@" >/dev/null 2>&1; then ok "$what"; else fail "$what"; fi
}
active() { "${ctl[@]}" is-active --quiet "$1"; }
inactive() { ! active "$1"; }
wait_for() { # wait_for SECONDS COMMAND...
    local n=$(($1 * 10))
    shift
    while [ "$n" -gt 0 ]; do
        "$@" >/dev/null 2>&1 && return 0
        sleep 0.1
        n=$((n - 1))
    done
    return 1
}

# Talk to a provider: the text, voice and diarization sockets speak lines or
# WebSocket; the probe only needs the connection to be accepted and answered.
probe_text() {
    python3 - "$providers/myna-text/text.sock" <<'PY'
import json, socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
s.sendall(b'{"op":"capabilities"}\n')
reply = json.loads(s.makefile().readline())
assert reply, reply
PY
}
probe_speech() {
    "${LIVE_CHECK_PYTHON:-$prefix/lib/myna/fake/bin/python}" - "$providers/myna-fake/speech.sock" <<'PY'
import asyncio, json, sys
from websockets.asyncio.client import unix_connect

async def main():
    async with unix_connect(sys.argv[1], ping_interval=None) as ws:
        await ws.send(json.dumps({"type": "capabilities.query"}))
        for _ in range(3):
            if json.loads(await ws.recv())["type"] == "capabilities":
                return
        raise SystemExit("no capabilities frame")

asyncio.run(main())
PY
}
probe_connect() { python3 -c 'import socket,sys; socket.socket(socket.AF_UNIX).connect(sys.argv[1])' "$1"; }

say "== no snapd"
check "snapd is not running" inactive snapd.service
check "no snap process" bash -c '! pgrep -x snapd'

say "== load the installed units"
"${ctl[@]}" daemon-reload
check "systemd sees myna-desktop.service" "${ctl[@]}" cat myna-desktop.service

say "== start the sockets: providers stay stopped, descriptors appear"
"${ctl[@]}" start "${sockets[@]}"
for socket in "${sockets[@]}"; do check "$socket listens" active "$socket"; done
check "myna-text is not running yet" inactive myna-text.service
check "myna-server@fake is not running yet" inactive myna-server@fake.service
for id in myna-text myna-piper myna-diarization myna-fake; do
    check "$id published a descriptor" grep -q "^PROVIDER_ID=$id\$" "$providers/$id/provider.env"
done
models=$("$prefix/bin/myna" models --json)
for role in text voice diarization speech; do
    check "myna models lists the $role provider" grep -q "\"role\": *\"$role\"" <<<"$models"
done

say "== a client connecting starts the provider"
check "text answers capabilities" probe_text
check "myna-text started on connect" wait_for 5 "${ctl[@]}" is-active --quiet myna-text.service
check "speech answers capabilities" probe_speech
check "myna-server@fake started on connect" wait_for 5 "${ctl[@]}" is-active --quiet myna-server@fake.service
check "piper accepts a connection" probe_connect "$providers/myna-piper/voice.sock"
check "diarization accepts a connection" probe_connect "$providers/myna-diarization/diarization.sock"
check "myna-diarization started on connect" wait_for 5 "${ctl[@]}" is-active --quiet myna-diarization.service

say "== the daemon"
"${ctl[@]}" start myna-desktop.service
check "myna-desktop is active" wait_for 10 "${ctl[@]}" is-active --quiet myna-desktop.service
check "daemon owns its bus name" wait_for 10 busctl --user status com.canonical.Myna.Dictation
status=$("$prefix/bin/myna" status --json || true)
check "myna status sees the daemon" grep -q '"daemon"' <<<"$status"

say "== reload and restart keep the socket"
inode_before=$(stat -c %i "$providers/myna-text/text.sock")
"${ctl[@]}" daemon-reload
check "daemon-reload leaves myna-text running" active myna-text.service
"${ctl[@]}" restart myna-text.service
check "myna-text is back after restart" wait_for 5 "${ctl[@]}" is-active --quiet myna-text.service
check "the socket is the same file" test "$inode_before" = "$(stat -c %i "$providers/myna-text/text.sock")"
check "text answers after the restart" probe_text
"${ctl[@]}" stop myna-text.service
check "a stopped provider is started again by the next connection" bash -c "$(declare -f probe_text); providers=$providers; probe_text"
check "myna-text was restarted by it" wait_for 5 "${ctl[@]}" is-active --quiet myna-text.service

say "== an idle speech server exits and the next connection starts it again"
config=${XDG_CONFIG_HOME:-$HOME/.config}/myna/backends/myna-fake.toml
mkdir -p "$(dirname "$config")"
echo 'sleep-idle-seconds = 2' >"$config"
"${ctl[@]}" restart myna-server@fake.service
check "speech answers with a short idle time" probe_speech
check "the idle server exits" wait_for 15 inactive myna-server@fake.service
check "its socket stays up" active myna-server@fake.socket
check "a new connection starts it again" probe_speech
rm -f "$config"

say "== stop"
"${ctl[@]}" stop myna-desktop.service "${sockets[@]}" myna-text.service myna-piper.service \
    myna-diarization.service myna-server@fake.service
for unit in myna-desktop.service myna-text.service myna-server@fake.service myna-diarization.service; do
    check "$unit stopped" inactive "$unit"
done
for id in myna-text myna-piper myna-diarization myna-fake; do
    check "$id withdrew its descriptor" test ! -e "$providers/$id/provider.env"
    check "$id left no socket" bash -c "! ls $providers/$id/*.sock"
done
check "the daemon released its bus name" bash -c '! busctl --user status com.canonical.Myna.Dictation'
check "no unit failed" bash -c "! systemctl --user --failed --no-legend | grep -q myna"

if [ "$failed" != 0 ]; then
    say "live-check: FAILED"
    exit 1
fi
say "live-check: all passed"
