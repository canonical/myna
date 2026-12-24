#!/usr/bin/env bash
# snapshot: installed
# shard: 7
# shellcheck disable=SC2016  # the commands expand in the VM
# A backend left on an engine no model fits (`use-engine nvidia-gpu` on a
# machine with no GPU switches anyway, and the server then has no model)
# shows "No model for ... fits" in Model Settings. Its "Switch back to the
# automatic engine" button, through one polkit prompt, runs `use-engine
# --auto`: the notice and the button go, the engine is one this machine can
# run and the server is up again.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

P=engine-recover-$REL
S=shots/engine-recover
BACKEND=$(on 'snap connections myna | sed -n "s/^.*myna:backend[[:space:]]\+\(myna-[a-z]*\):provider.*$/\1/p"')
case "$BACKEND" in
    myna-whisper | myna-parakeet) ;;
    *) echo "FAIL: a backend with a GPU engine is connected (got '$BACKEND')" >&2; exit 1 ;;
esac
MODELCTL="$BACKEND.${BACKEND#myna-}"
echo "connected backend: $BACKEND ($MODELCTL)"
CHIP="speech model, choose another or open its settings"
BUTTON="Switch back to the automatic engine"

# The state a person reaches: modelctl switched to an engine nothing here can
# run, exiting 0.
on "sudo snap connect $BACKEND:hardware-observe; sudo timeout 900 $MODELCTL use-engine nvidia-gpu --assume-yes </dev/null" >/dev/null 2>&1
assert_on "the backend sits on an engine no model fits" \
    "sudo $MODELCTL status --format=json | jq -e '.model == null and (.notices | length > 0)'"

# systemd refuses a start within 10 s of the crash loop's last one, which a
# person opening Settings never meets: let the loop run out first.
on "for _ in \$(seq 120); do systemctl is-failed --quiet snap.$BACKEND.server.service && break; sleep 1; done; sleep 15" >/dev/null 2>&1

shot --polkit allow --monitor "$P" \
    waitfor:Diagnostics "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
    "click:$CHIP" "popclick:Model Settings" "waitfor:Needs attention@list item" \
    "waitfor:$BUTTON@$BTN" shot:$S/01-notice.png \
    "click:$BUTTON@$BTN" shot:$S/02-switching.png \
    "gone:$BUTTON@list item" "gone:Needs attention@list item" shot:$S/03-recovered.png \
    || { echo "recover run failed" >&2; exit 1; }

assert_on "the engine is one this machine can run" \
    "sudo $MODELCTL status --format=json | jq -e '.engine != \"nvidia-gpu\" and .model != null and (.notices | length == 0)'"
assert_soon "the server is up again" "systemctl is-active --quiet snap.$BACKEND.server.service"
suite_status
