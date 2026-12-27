#!/bin/bash
# Lab probe: SIGKILL the tree's daemon, a backend or the HUD at the press, in
# mid-speech and while the dictation is finalizing, and what the person finds
# after: the next dictation works within 5 s without any action, nothing is
# typed twice, the IBus engine is the one it was and no pill is left up.
# Victims are the probe's own units and processes, killed by recorded pid.
# Push, with --snapshot rig: myna-desktop dev-up.sh the schemas srv.tgz
# (server/src of the tree) desktop-lib.sh dictation-lib.sh field-app.py
# hud-clients.py, and on Plasma and Xfce myna-hud-host and myna-hud (--bin
# myna-desktop,myna-config:myna-hud-host,myna-config:myna-hud). One line per
# case in out/cases.txt; the probe exits 1 when a case fails.
cd ~/lab || exit 1
# shellcheck source=dev/lab/probes/desktop-lib.sh
source ./desktop-lib.sh
mkdir -p out tree/dev tree/client/data/glib-2.0/schemas tree/target/debug "$HOME/myna-shot/out"
tar xzf srv.tgz -C tree
mv dev-up.sh tree/dev/ && mv ./*.gschema.xml tree/client/data/glib-2.0/schemas/
# Pushed beside it on noble, whose websockets 10.4 the server needs this for: dev/compat/sitecustomize.py.
mkdir -p tree/dev/compat && { mv sitecustomize.py tree/dev/compat/ 2>/dev/null || true; }
cp myna-desktop tree/target/debug/ && chmod +x tree/dev/dev-up.sh tree/target/debug/myna-desktop
cp dictation-lib.sh field-app.py hud-clients.py "$HOME/myna-shot/" && chmod +x "$HOME/myna-shot/field-app.py"
echo myna-dev-daemon.service > "$HOME/myna-shot/unit"
python3 -c 'import numpy, websockets' 2>/dev/null ||
    sudo apt-get install -y -qq python3-numpy python3-websockets >/dev/null 2>&1
# shellcheck source=e2e-tests/tools/dictation-lib.sh
source "$HOME/myna-shot/dictation-lib.sh"
DEVUP="tree/dev/dev-up.sh"
HUD=0
if [ "$LAB_DESKTOP" != gnome ] && [ -x myna-hud-host ] && [ -x myna-hud ]; then
    cp myna-hud-host myna-hud "$HOME/myna-shot/"
    HUD=1
fi

if [ "$LAB_DESKTOP" = kde ]; then timeout 60 ibus start --type kde-wayland >/dev/null 2>&1; sleep 2; fi
# Keep the core of an IBus daemon that crashes (no download: kernel core files, no coredump package).
sudo -n sysctl -qw kernel.core_pattern="$PWD/out/core.%e.%p" 2>/dev/null
for p in $(pgrep -u "$USER" -x ibus-daemon); do sudo -n prlimit --pid "$p" --core=unlimited:unlimited; done
dpkg-query -W ibus libibus-1.0-5 libglib2.0-0t64 > out/ibus-pkgs.txt 2>&1
field_start || { echo "no field app"; exit 1; }

# A microphone that never goes quiet, so no dictation ends for silence.
systemd-run --user --quiet --collect --unit=labmic pw-loopback -m '[ FL ]' \
    --capture-props='media.class=Audio/Sink node.name=lab_mic_in node.description=LabMicIn' \
    --playback-props='media.class=Audio/Source node.name=lab_mic node.description=LabMic'
node() { pw-dump | jq -er --arg n "$1" '.[] | select(.info.props["node.name"] == $n) | .id'; }
for _ in $(seq 50); do node lab_mic >/dev/null 2>&1 && node lab_mic_in >/dev/null 2>&1 && break; sleep 0.2; done
wpctl set-default "$(node lab_mic)"
wpctl set-default "$(node lab_mic_in)"
python3 - <<'PY'
import math, struct, wave
rate = 16000
with wave.open("tone.wav", "wb") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate)
    for k in range(600):
        w.writeframes(b"".join(struct.pack("<h", int(9000 * math.sin(2 * math.pi * (300 + 40 * (k % 10)) * i / rate))) for i in range(rate // 2)))
PY
pw-play --target lab_mic_in tone.wav > out/play.log 2>&1 &
PLAY=$!
trap 'kill "$PLAY" 2>/dev/null; [ -z "${HOSTPID:-}" ] || kill "$HOSTPID" 2>/dev/null' EXIT

MYNA_DEV_TARGET=$PWD/tree/target $DEVUP up --no-build --no-config --backend fake \
    -- --hold-final 3 > out/dev-up.log 2>&1 || { cat out/dev-up.log; exit 1; }
wait_until 30 dictation_state_is idle || { echo "no idle daemon"; exit 1; }
if [ $HUD = 1 ]; then
    journal_mark
    hud_host_start || { echo "no HUD"; exit 1; }
    HOSTPID=$(pgrep -u "$USER" -x myna-hud-host | head -1)
    wait_until 20 hud_registered
fi
field_focus other; field_focus plain

unit_pid() { systemctl --user show -p MainPID --value "$1"; }
engine() { session_env; ibus engine 2>/dev/null; }
HEARD='quick brown fox'
PHRASE2='lazy dog'

heard_more() { [ "$(field_get plain | grep -oiE -- "$HEARD" | wc -l)" -gt "$N0" ]; }

# victim PID: the one process to kill, recorded now.
victim_pid() {
    case $1 in
        daemon) unit_pid myna-dev-daemon ;;
        backend) unit_pid myna-dev-backend ;;
        hud) pgrep -u "$USER" -x myna-hud | head -1 ;;
        host) echo "$HOSTPID" ;;
        none) echo $$ ;;
    esac
}

: > out/cases.txt
FAILS=0
# case VICTIM POINT (victim none: the control, nothing is killed): one dictation, one kill, then the next dictation.
# Point quick kills at the press as press does, then presses again the moment the restarted daemon answers,
# with no idle wait: a startup hand-back must not cut that dictation.
run_case() {
    local victim=$1 point=$2 eng_idle pid t0 recovered=-1 flags=() info=() eng0 eng1 before n0 m0 now
    wait_until 30 dictation_state_is idle || { echo "$victim/$point: not idle at the start"; FAILS=$((FAILS + 1)); return; }
    field_clear; field_focus other; field_focus plain
    eng0=$(engine)
    pid=$(victim_pid "$victim")
    if [ -z "$pid" ] || [ "$pid" = 0 ]; then
        echo "$victim/$point: no pid to kill"
        FAILS=$((FAILS + 1))
        return
    fi
    dictation_toggle
    case $point in
        press | quick) ;;
        mid)
            wait_until 10 dictation_state_is recording
            wait_until 20 field_has plain "$HEARD" ;;
        final)
            wait_until 10 dictation_state_is recording
            wait_until 20 field_has plain "$HEARD"
            dictation_toggle
            wait_until 5 dictation_state_is finalizing ;;
    esac
    t0=$(date +%s.%N)
    if [ "$victim" = none ]; then
        if [ "$point" != final ]; then
            wait_until 10 dictation_state_is recording
            wait_until 10 field_has plain "$HEARD"
            dictation_toggle
        fi
        wait_until 15 dictation_state_is idle
    else
        kill -9 "$pid"
        {
            echo "after the kill: ibus=$(pgrep -u "$USER" -x ibus-daemon | tr "\n" " ") engine=$(engine) file=$(cat "$XDG_RUNTIME_DIR/myna-ibus-displaced" 2>&1)"
            sleep 2
            echo "2 s on: engine=$(engine) file=$(cat "$XDG_RUNTIME_DIR/myna-ibus-displaced" 2>&1) daemon=$(unit_pid myna-dev-daemon)"
        } > "out/diag-$victim-$point${CASE_N:+-$CASE_N}.txt" &
        # The HUD is no part of the dictation: it goes on, and is stopped as a person would.
        case $victim in hud|host)
            wait_until 3 dictation_state_is recording && [ "$point" != final ] && { sleep 1; dictation_toggle; }
            wait_until 15 dictation_state_is idle ;;
        esac
    fi
    # What the person is left with once the daemon is back and idle, before any further dictation.
    if [ "$victim" = daemon ] && [ "$point" != quick ]; then
        wait_until 30 dictation_state_is idle
        sleep 2
        eng_idle=$(engine)
        [ "$eng0" = "$eng_idle" ] || flags+=("engine-at-idle:${eng0:-none}->${eng_idle:-none}")
    fi
    # The next dictation: idle, then a press that reaches recording.
    local deadline=$((SECONDS + 30))
    while [ $SECONDS -lt $deadline ]; do
        if [[ "$(dictation_prop State)" =~ ^(idle|error|notice)$ ]] && before=$(field_get plain) && dictation_toggle && wait_until 2 dictation_state_is recording; then
            recovered=$(awk -v a="$(date +%s.%N)" -v b="$t0" 'BEGIN { printf "%.2f", a - b }')
            break
        fi
        sleep 0.2
    done
    # `before` is what the cut dictation left, read before the new one added to it.
    n0=$(printf '%s' "$before" | grep -oiE -- "$HEARD" | wc -l)
    m0=$(printf '%s' "$before" | grep -oiE -- "$PHRASE2" | wc -l)
    [ "$n0" -le 1 ] || flags+=("typed-twice-before")
    if [ "$recovered" != -1 ]; then
        N0=$n0
        wait_until 10 heard_more || flags+=("no-text")
        dictation_state_is recording && dictation_toggle
        wait_until 15 dictation_state_is idle || flags+=("not-idle")
        now=$(field_get plain)
        [ "$(printf '%s' "$now" | grep -oiE -- "$HEARD" | wc -l)" = $((n0 + 1)) ] || flags+=("heard-count")
        [ "$(printf '%s' "$now" | grep -oiE -- "$PHRASE2" | wc -l)" = $((m0 + 1)) ] || flags+=("phrase2-count")
    else
        flags+=("no-recovery")
        dictation_state_is recording && dictation_toggle
    fi
    case $victim in none|hud|host) ;; *) awk -v r="$recovered" 'BEGIN { exit !(r >= 0 && r <= 5) }' || flags+=("slow") ;; esac
    if [ $HUD = 1 ]; then wait_until 5 pill_gone || flags+=("pill-stuck"); fi
    case $victim in
        hud) wait_until 10 pgrep -u "$USER" -x myna-hud >/dev/null && info+=("hud-respawned") || info+=("hud-not-respawned") ;;
    esac
    eng1=$(engine)
    # noble's ibus-daemon 1.5.29 segfaults when its client is killed at the press: say so, it is no Myna fault.
    pgrep -u "$USER" -x ibus-daemon >/dev/null || flags+=("ibus-daemon-gone(segfaults:$(sudo -n dmesg 2>/dev/null | grep -c 'ibus-daemon.*segfault'))")
    [ "$eng0" = "$eng1" ] || flags+=("engine:${eng0:-none}->${eng1:-none}")
    printf '%s %s recovered=%.1fs %s\n' "$victim" "$point" "$recovered" "${flags[*]:-ok} ${info[*]}" | tee -a out/cases.txt
    [ ${#flags[@]} -eq 0 ] || FAILS=$((FAILS + 1))
    journalctl --user -u myna-dev-daemon -u myna-dev-backend --no-pager -o short-precise \
        > "out/journal-$victim-$point${CASE_N:+-$CASE_N}.log" 2>&1
    journalctl --user --no-pager -o short-precise --since "-90s" > "out/user-journal-$victim-$point${CASE_N:+-$CASE_N}.log" 2>&1
    sudo -n dmesg 2>&1 | tail -30 > "out/kernel-$victim-$point${CASE_N:+-$CASE_N}.txt"
    wait_until 30 dictation_state_is idle
    if [ "$victim" = host ]; then
        # No autostart brings the host back inside a session: a person logs in again.
        journal_mark
        hud_host_start
        HOSTPID=$(pgrep -u "$USER" -x myna-hud-host | head -1)
        wait_until 20 hud_registered
    fi
}

# A pushed `cases.only` (lines of "VICTIM POINT") replaces the matrix: to repeat one case.
if [ -s cases.only ]; then
    CASE_N=0; while read -r v p; do CASE_N=$((CASE_N + 1)); run_case "$v" "$p"; done < cases.only
    echo "$FAILS case(s) failed"
    $DEVUP down >> out/dev-up.log 2>&1
    [ "$FAILS" = 0 ]
    exit
fi
victims="none daemon backend"
[ $HUD = 0 ] || victims="$victims hud host"
for v in $victims; do
    for p in press mid final; do
        # One control is enough to prove the probe sees a clean dictation as clean.
        [ "$v" != none ] || [ "$p" = mid ] || continue
        run_case "$v" "$p"
    done
done
# A press the moment the restarted daemon answers, inside the startup hand-back's retries.
run_case daemon quick

echo "$FAILS case(s) failed"
$DEVUP down >> out/dev-up.log 2>&1
[ "$FAILS" = 0 ]
