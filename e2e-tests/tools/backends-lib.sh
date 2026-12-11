# shellcheck shell=bash
# Helpers of the backends suite, sourced after dictation-lib.sh in the VM.

STATES_LOG=$HOME/myna-shot/out/states.log
STATES_PID=$HOME/myna-shot/states.pid

# Record every State the daemon announces from now on, in order.
states_watch_start() {
    : > "$STATES_LOG"
    session_env
    setsid gdbus monitor --session --dest "$DAEMON" --object-path "$DAEMON_PATH" \
        >"$STATES_LOG" 2>&1 </dev/null &
    echo $! > "$STATES_PID"
    sleep 0.5
}
states_watch_stop() { kill "$(cat "$STATES_PID")" 2>/dev/null; true; }
# The States seen, one line.
states_seen() { grep -o "'State': <'[a-z]*'>" "$STATES_LOG" | sed -E "s/.*<'(.*)'>/\1/" | tr '\n' ' '; }
# The states went recording, then finalizing, then idle, and never error.
states_in_order() {
    local seen
    seen=$(states_seen)
    echo "states: $seen"
    case " $seen " in *" error "*) return 1 ;; esac
    printf '%s\n' "$seen" | grep -qE '(^| )recording (.* )?finalizing (.* )?idle $'
}
# The daemon has no error to report.
no_last_error() { [ -z "$(dictation_prop LastError)" ]; }

# The server of snap $1 (the one the daemon connects to) logged since $2.
server_log() { sudo journalctl -u "snap.$1.server.service" --since "@$2" --no-pager -o cat; }
# The system journal holds no AppArmor denial since $1.
no_apparmor_denial() { ! sudo journalctl --since "@$1" --no-pager | grep -E 'apparmor="DENIED".*(profile|label)="snap\.myna-' \
    | grep -vE 'name="/proc/[0-9]+/environ"' | grep -q .; }

# Hold a model's server still, so the daemon waits in finalizing.
server_freeze() { sudo systemctl kill -s STOP --kill-whom=all "snap.$1.server.service"; }
server_thaw() { sudo systemctl kill -s CONT --kill-whom=all "snap.$1.server.service"; }

# The HUD process exists (the pill's window is only mapped on Xfce and Plasma).
hud_up() { pgrep -u "$USER" -x myna-hud >/dev/null; }
# How many of the words (a regex alternation) the field's text holds, as a
# number of distinct words.
words_heard() {
    field_get plain | tr '[:upper:]' '[:lower:]' | grep -oE "$1" | sort -u | wc -l
}
