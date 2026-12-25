#!/usr/bin/env bash
# snapshot: dictation
# desktops: kde
# shard: 20
# The HUD host outlives its compositor. KWin crashes (SEGV, as a bug in it
# does) and systemd starts it again within seconds; the host used to take the
# lost display for the end of the session and stay gone until the next login,
# so there was no pill. It now waits for the display and asks the daemon for
# the HUD again.
#
#   1. the HUD runs under the host, registered with the daemon
#   2. KWin is killed: it is a new process, the host is the same one, and it
#      says the display went and came back
#   3. a HUD is running again, a new one, registered afresh
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
# kwin_wayland_wrapper starts kwin_wayland again when that one crashes.
KWIN='pgrep -u "$USER" -x kwin_wayland'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
evidence() {
    dict "cd myna-shot/out
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}

echo "-- 1. the HUD runs under the host"
on 'mkdir -p myna-shot/out'
assert_dict "the daemon is up and idle" 'wait_until 30 dictation_state_is idle'
dict journal_mark
assert_dict "the host runs the HUD" 'hud_host_start'
assert_dict "the HUD is registered with the daemon" 'wait_until 30 hud_registered'
on "$KWIN > myna-shot/out/kwin-before; pgrep -u \$USER -x myna-hud-host > myna-shot/out/host-before; pgrep -u \$USER -x myna-hud > myna-shot/out/hud-before" >/dev/null 2>&1
assert_on "KWin's, the host's and the HUD's processes are known" \
    'for f in kwin-before host-before hud-before; do test -s myna-shot/out/$f; done'

echo "-- 2. KWin crashes and comes back"
dict journal_mark
assert_on "KWin is killed with SEGV" 'kill -SEGV "$(pgrep -u "$USER" -x kwin_wayland)"'
assert_soon "KWin is a new process" "k=\$($KWIN) && [ \"\$k\" != \"\$(cat myna-shot/out/kwin-before)\" ]"
assert_soon "the host noticed the display go and come back" \
    "grep -q 'the display is back' myna-shot/out/hud-host.log"
assert_on "the host is the same process" \
    '[ "$(pgrep -u "$USER" -x myna-hud-host)" = "$(cat myna-shot/out/host-before)" ]'

echo "-- 3. the HUD is back"
assert_dict "a new HUD is running" \
    'wait_until 60 sh -c "p=\$(pgrep -u \$USER -x myna-hud) && [ \"\$p\" != \"\$(cat myna-shot/out/hud-before)\" ]"'
assert_dict "it is registered with the daemon afresh" 'wait_until 30 hud_registered'
assert_dict "as the layer-shell host" 'hud_host_kind_is layer-shell'
evidence
on 'cp ~/myna-shot/out/hud-host.log ~/myna-shot/out/hud-host-final.log' >/dev/null 2>&1 || true
suite_status
