#!/usr/bin/env bash
# The gpu-nvidia engines and the HUD under the AppArmor denial gate, on a host
# with a desktop session, an NVIDIA driver and the engines' snaps installed:
#   gate.sh ENGINE            ENGINE is parakeet or whisper
# Needs sudo -n; the gate is the repo's tests/lib/apparmor_denials.py (GATE_LIB).
# Exits 0 only when the engine ran on the GPU, the HUD was up, a dictation was
# typed (unless GATE_TYPED=0), no denial is unexpected, and the same journal is red once the NVIDIA
# entries are off the allowlist (so the run proves the gate saw them).
set -uo pipefail
engine=$1
W=${GATE_DIR:-$HOME/gpu-gate-tmp}
LIB=${GATE_LIB:-$(cd "$(dirname "$0")/../lib" && pwd)}
mkdir -p "$W"
PHRASE="the quick brown fox jumps over the lazy dog"
uid=$(id -u)
export XDG_RUNTIME_DIR=/run/user/$uid DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus
export WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-wayland-0}
D=(com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation)
prop() { busctl --user get-property "${D[@]}" "$1" | sed 's/^[a-z] //; s/"//g'; }
say() { printf '%s %s\n' "$(date +%T)" "$*" | tee -a "$W/$engine.log"; }

[ -s "$W/phrase.wav" ] || espeak-ng -v en-us -s 125 -p 35 -w "$W/phrase.wav" "$PHRASE"
snap="myna-$engine"
start=$(date +%s)
say "engine $engine since $start"

# One provider only, so the daemon has no other to pick. A change of the
# connection restarts the daemon: wait for the new one, not the old one's idle.
daemon_pid() { systemctl --user show -p MainPID --value snap.myna.myna.service; }
pid=$(daemon_pid)
connected=$(snap connections myna | awk '$1 ~ /inference-provider/ && $2 == "myna:backend" {print $3}')
if [ "$connected" != "$snap:provider" ]; then
    for p in $connected; do
        sudo -n snap disconnect myna:backend "$p" >/dev/null
    done
    sudo -n snap connect myna:backend "$snap:provider" || { say "connect failed"; exit 2; }
    for _ in $(seq 60); do [ "$(daemon_pid)" != "$pid" ] && break; sleep 1; done
fi
for _ in $(seq 60); do [ "$(prop State 2>/dev/null)" = idle ] && break; sleep 1; done
sleep 3
say "daemon state $(prop State 2>&1), pid $(daemon_pid)"

# The engine's server, restarted inside the window: CUDA's initialisation, which
# is what meets the driver, runs once per process.
sudo -n snap restart "$snap.server" >/dev/null
sleep 3

# A HUD that starts inside the window: its GL initialisation is what meets the
# NVIDIA driver, and a HUD already up has done it before the journal cursor.
systemctl --user stop 'snap.myna.hud-*.scope' 2>/dev/null
for _ in $(seq 30); do systemctl --user list-units --no-legend 'snap.myna.hud-*.scope' | grep -q running && break; sleep 1; done
sleep 3

# The microphone: a virtual source over a null sink, played from a loop.
sink=gatesink
prev=$(pactl get-default-source)
pactl load-module module-null-sink sink_name=$sink >"$W/mod1"
pactl load-module module-remap-source master=$sink.monitor source_name=gatemic >"$W/mod2"
pactl set-default-source gatemic
# Older shellcheck flags the body (SC2317), newer the function (SC2329).
# shellcheck disable=SC2317,SC2329 # run by the EXIT trap
cleanup() {
    pactl set-default-source "$prev"
    pactl unload-module "$(cat "$W/mod2")"; pactl unload-module "$(cat "$W/mod1")"
    [ -z "${loop:-}" ] || kill "$loop" 2>/dev/null
    [ -z "${editor:-}" ] || systemctl --user stop "$editor" 2>/dev/null
}
trap cleanup EXIT
(while :; do pw-play --target $sink "$W/phrase.wav"; sleep 0.5; done) & loop=$!

# A focused text field to type into.
editor=gate-editor-$$
systemd-run --user --collect --unit="$editor" --setenv=WAYLAND_DISPLAY="$WAYLAND_DISPLAY" gnome-text-editor --new-window >/dev/null 2>&1
sleep 4

before=$({ wc -l <"$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl"; } 2>/dev/null || echo 0)
say "toggle on"
timeout 60 busctl --user call "${D[@]}" Toggle >/dev/null || say "note: Toggle did not return in 60 s (rc $?)"
# The HUD and the engine's CUDA context come up some seconds after the press
# (a cold model loads first): wait for both, up to a minute.
hud=
gpu=
for _ in $(seq 60); do
    [ -n "$hud" ] || hud=$(systemctl --user list-units --no-legend 'snap.myna.hud-*.scope' | grep running)
    gpu=$(sudo -n timeout 20 nvidia-smi --query-compute-apps=pid,name --format=csv,noheader 2>&1)
    [ -n "$hud" ] && grep -q "/snap/$snap/.*python" <<<"$gpu" && break
    sleep 1
done
say "hud: $hud"
say "gpu apps (recording): $(tr '\n' ';' <<<"$gpu")"
sleep 3
timeout 60 busctl --user call "${D[@]}" Toggle >/dev/null || say "note: Toggle did not return in 60 s (rc $?)"
# A cold model loads inside the first dictation (Parakeet's takes tens of seconds).
history=$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl
for _ in $(seq 120); do
    if [ "${GATE_TYPED:-1}" = 0 ]; then
        # No history to wait for: wait for the engine to say where it runs.
        sudo -n journalctl -u "snap.$snap.server.service" --since "@$start" --no-pager 2>/dev/null \
            | grep -q -E "effective CTranslate2 compute type|encoder: fp32 on cuda|serving on the CPU|did not load" && break
        sleep 1
        continue
    fi
    [ "$({ wc -l <"$history"; } 2>/dev/null || echo 0)" -gt "$before" ] && [ "$(prop State)" = idle ] && break
    sleep 1
done
sleep 1
after=$({ wc -l <"$history"; } 2>/dev/null || echo 0)
say "records $before -> $after; last: $(tail -n1 "$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl" | cut -c1-300)"

# shellcheck disable=SC2024 # the files are the user's
sudo -n journalctl --since "@$start" --no-pager -o short-iso >"$W/$engine.journal" 2>&1
# shellcheck disable=SC2024
sudo -n journalctl -u "snap.$snap.server.service" --since "@$start" --no-pager >"$W/$engine.server.log" 2>&1
say "cuda evidence: $(grep -hE "on cuda|CUDA|serving on the CPU|did not load" "$W/$engine.server.log" | tail -n3 | tr '\n' '|')"

fail=0
[ -n "$hud" ] || { say "FAIL the HUD was not running during the dictation"; fail=1; }
# The engine's own log line is the evidence a CPU fallback cannot fake; the
# compute process is the second, where the driver shows it to this user.
grep -q "/snap/$snap/.*python" <<<"$gpu" || say "note: no $snap compute process in nvidia-smi"
if [ "$engine" = whisper ]; then
    # CTranslate2 serves float16 on a GPU only.
    grep -q "effective CTranslate2 compute type is float16" "$W/$engine.server.log" || { say "FAIL whisper did not load float16 (CPU?)"; fail=1; }
fi
if [ "$engine" = parakeet ]; then
    grep -q "encoder: fp32 on cuda" "$W/$engine.server.log" || { say "FAIL no 'encoder: fp32 on cuda' line"; fail=1; }
    ! grep -q "serving on the CPU\|did not load" "$W/$engine.server.log" || { say "FAIL the engine fell back to the CPU"; fail=1; }
fi
if [ "${GATE_TYPED:-1}" = 0 ]; then
    # A headless session has no focused field to type into: the engine's
    # transcript of the same phrase, through the daemon's own client, stands
    # in. A GPU engine that loads and then outputs nothing fails here.
    sudo -n cp "$W/phrase.wav" /var/snap/myna/current/gate-phrase.wav
    { printf '\n'; sleep 40; } | (cd / && timeout 120 sudo -n myna.testbed \
        --clip /var/snap/myna/current/gate-phrase.wav --language en --mode batch) >"$W/$engine.transcript" 2>&1
    text=$(grep '^✓ ' "$W/$engine.transcript" | tail -n1 | tr '[:upper:]' '[:lower:]')
    say "transcript: $text"
    heard=0
    for w in quick brown fox jumps lazy dog; do
        case $text in *"$w"*) heard=$((heard + 1)) ;; esac
    done
    [ "$heard" -ge 3 ] || { say "FAIL the engine's transcript has $heard of the 6 phrase words"; fail=1; }
elif ! { [ "$after" -gt "$before" ] && tail -n1 "$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl" | grep -q '"outcome":"typed"'; }; then
    say "FAIL no dictation was typed"; fail=1
fi
if [ "$fail" != 0 ]; then
    say "diagnostics: the daemon"
    journalctl --user --since "@$start" --no-pager -o cat 2>&1 | grep -v "^$\|toast not shown" | tail -60
    say "diagnostics: dictation state: $(prop State 2>&1) / $(prop LastError 2>&1)"
    find "$HOME/snap/myna" -name 'history*' 2>&1
    say "diagnostics: the shell"
    journalctl --user -u lab-shell --no-pager -o cat 2>&1 | grep -i -E "myna|extension" | tail -20
    gnome-extensions info myna-shell@canonical.com 2>&1 | head -8
    say "diagnostics: the session"
    pactl list short sources 2>&1
    pgrep -a ibus 2>&1
    busctl --user list --no-pager 2>&1 | grep -i -E "myna|ibus|Shell" | cut -c1-120
    tail -n 30 "$W/$engine.server.log"
fi
say "gate (green expected):"
python3 -I "$LIB/apparmor_denials.py" "$W/$engine.journal" | tee -a "$W/$engine.log" || fail=1
say "gate with the NVIDIA entries removed (red expected):"
if python3 -I - "$LIB" "$W/$engine.journal" <<'PY' | tee -a "$W/$engine.log"
import re, sys
sys.path.insert(0, sys.argv[1])
import apparmor_denials as g
g.ALLOWED = tuple(a for a in g.ALLOWED if not re.search(r"NVIDIA|CUDA", a.reason, re.I))
sys.exit(g.main([sys.argv[2]]))
PY
then say "FAIL the gate stayed green without the NVIDIA entries"; fail=1; fi
say "result: $([ $fail = 0 ] && echo PASS || echo FAIL)"
exit "$fail"
