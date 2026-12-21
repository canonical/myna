#!/usr/bin/env bash
# Inside dev/nested-session.sh: see run.sh.
OUT=$1
RIG=$MYNA_RIG
export GSETTINGS_BACKEND=keyfile OUT RIG
uuid=myna-shell@canonical.com
mkdir -p "$XDG_CONFIG_HOME/glib-2.0/settings" "$XDG_DATA_HOME/gnome-shell/extensions"
cp -r "$MYNA_EXT" "$XDG_DATA_HOME/gnome-shell/extensions/$uuid"
cat > "$XDG_CONFIG_HOME/glib-2.0/settings/keyfile" <<K
[org/gnome/shell]
enabled-extensions=['$uuid']
welcome-dialog-last-shown-version='999'
K
STATE=$OUT/state.json
export STATE
echo '{"shown":false,"captions":[]}' > "$STATE"
FAILED=0
check() { if "${@:2}"; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi; }

start_shell() {
    gnome-shell --headless --wayland --no-x11 --unsafe-mode \
        --virtual-monitor 1920x1080 --virtual-monitor 1280x720 > "$OUT/shell-$1.log" 2>&1 &
    SHELL_PID=$!
    for _ in $(seq 60); do ev '1' | grep -q true && break; sleep 0.5; done
    sleep 3
}
ev() { gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell --method org.gnome.Shell.Eval "$1" 2>&1; }
shot() { gdbus call --session --dest org.gnome.Shell.Screenshot --object-path /org/gnome/Shell/Screenshot --method org.gnome.Shell.Screenshot.Screenshot false false "$OUT/$1.png" >/dev/null 2>&1; echo "shot $1"; }
export -f ev shot
# shellcheck disable=SC2329 # runs from the trap
cleanup() { jobs -p | xargs -r kill 2>/dev/null; }
trap cleanup EXIT

start_shell 1
gjs "$RIG/fake-daemon.js" "$STATE" > "$OUT/daemon.log" 2>&1 &
sleep 1
# shellcheck source=dev/lab/nested/captions-monitors/lib.sh
source "$RIG/lib.sh"
vp_init
warm
A=$(cap meet "Meeting · Firefox" listening "" "so the second quarter numbers came in above what we planned" 40)
setstate "{\"shown\":true,\"captions\":[$A]}"
shot 1-first-monitor
actors > "$OUT/actors-default.json"
read -r PX PY < <(python3 - <<P
import json
a=json.loads(open("$OUT/actors-default.json").read().replace("'",'"'))
p=[x for x in a if x[0]=="pill"][0]
print(int(p[1]+p[3]/2), int(p[2]+p[4]/2))
P
)
# Onto the pill to reveal it, then drag it across to the second monitor.
mv $((PX - 5)) $((PY - 20)); mv "$PX" "$PY"; sleep 0.5
press; mv 1900 300; mv 2300 300; mv 2400 320; release
mv 2700 650; sleep 1
shot 2-moved
actors > "$OUT/actors-moved.json"
layout=$XDG_CONFIG_HOME/myna-shell/captions-layout.json
# shellcheck disable=SC2329 # runs through check
on_second() { python3 - "$1" <<'P'
import json, sys
a = json.loads(open(sys.argv[1]).read().replace("'", '"'))
b = [x for x in a if x[0] == "box"]
sys.exit(0 if b and b[0][1] >= 1920 else 1)
P
}
check "the dragged box is on the second monitor" on_second "$OUT/actors-moved.json"
check "the layout stores monitor 1" grep -q '"monitor":1' "$layout"

# The pointer back on the first monitor, so a pointer cannot place the box.
mv 100 100
gnome-extensions disable $uuid; sleep 1
gnome-extensions enable $uuid; sleep 2
shot 3-extension-restarted
actors > "$OUT/actors-extension-restarted.json"
check "the box stays on the second monitor after the extension restarts" on_second "$OUT/actors-extension-restarted.json"

# The whole Shell, with the same layout file and the daemon still running.
kill "$SHELL_PID"; wait "$SHELL_PID" 2>/dev/null
sleep 2
start_shell 2
setstate "{\"shown\":true,\"captions\":[$A]}"
sleep 1
shot 4-shell-restarted
actors > "$OUT/actors-shell-restarted.json"
check "the box stays on the second monitor after the Shell restarts" on_second "$OUT/actors-shell-restarted.json"
exit "$FAILED"
