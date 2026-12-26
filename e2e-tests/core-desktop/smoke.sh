#!/bin/bash
# The Core Desktop smoke: on a VM booted by `vm.sh OUT up`, install the
# Myna snaps under test with the fake backend and the driver snap, play a
# clip into a virtual microphone, dictate into the e2e field app, and
# check what a user would see and that the daemon hears the clip. With no
# field or HUD, check that the notification service accepts the error toast.
# Artifacts (journal, denials, connections, screenshot) go to OUT/artifacts.
#
#   smoke.sh OUT SNAP_DIR
#
# SNAP_DIR holds myna_*.snap, myna-fake-backend_*.snap and
# myna-e2e-driver_*.snap. Exit 0 only when every check passed.
set -uo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=$(cd "$1" && pwd)
snaps=$(cd "$2" && pwd)
art=$out/artifacts
mkdir -p "$art"
vm() { "$here/vm.sh" "$out" "$@"; }
failed=0
check() { # NAME COMMAND...: run a check in the VM, record pass/fail
    local name=$1; shift
    if vm ssh "$@" >"$art/$name.log" 2>&1; then
        echo "PASS $name"
    else
        echo "FAIL $name (see artifacts/$name.log)"; tail -n 5 "$art/$name.log" | sed 's/^/    /'
        failed=1
    fi
}

one() { # one file matching the glob $1 in SNAP_DIR
    local f
    f=$(find "$snaps" -maxdepth 1 -name "$1" -print -quit)
    [ -n "$f" ] || { echo "no $1 in $snaps" >&2; exit 2; }
    echo "$f"
}
myna=$(one 'myna_*.snap'); fake=$(one 'myna-fake-backend_*.snap'); driver=$(one 'myna-e2e-driver_*.snap')
vm put "$myna" "$fake" "$driver" "$here/in-vm.sh" "$here/../tools/zh-sentence.wav"

check install bash /tmp/in-vm.sh install "$(basename "$myna")" "$(basename "$fake")" "$(basename "$driver")"
check connections bash /tmp/in-vm.sh connections
check daemon bash /tmp/in-vm.sh daemon
# Denials count from here: before the connections exist every cross-snap
# call is refused by design.
start=$(vm ssh date +%s)
check mic bash /tmp/in-vm.sh mic /tmp/zh-sentence.wav
check field bash /tmp/in-vm.sh field
# The explicit setup request opens the "Add Keyboard Shortcuts" dialog;
# accept it through its Add mnemonic, as a user would click Add.
check portal-request bash /tmp/in-vm.sh portal request
vm key alt a || failed=1
check portal-bound bash /tmp/in-vm.sh portal bound
check dictation bash /tmp/in-vm.sh dictate
check hears bash /tmp/in-vm.sh hears
check hud bash /tmp/in-vm.sh hud
check notification bash /tmp/in-vm.sh notification
vm put "$here/denials.allow"
check denials bash /tmp/in-vm.sh denials "$start" /tmp/denials.allow

vm shot "$art/screen.png" || true
vm ssh "journalctl -b --no-pager -o short-monotonic" >"$art/journal.log" 2>&1 || true
vm ssh "journalctl --user -b --no-pager" >"$art/user-journal.log" 2>&1 || true
# The daemon's own lines: daemon.log is the output of the `daemon` check above.
vm ssh "journalctl --user -b --no-pager -u snap.myna.myna.service" >"$art/myna-daemon.log" 2>&1 || true
vm ssh "snap connections myna; snap list" >"$art/snaps.log" 2>&1 || true
exit "$failed"
