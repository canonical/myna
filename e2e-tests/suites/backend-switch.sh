#!/usr/bin/env bash
# snapshot: installed
# shard: 20
# Backend switching from the As spoken editor's Model > Change the Shared
# Model: with
# parakeet connected and whisper also installed, picking Whisper raises snapd's polkit prompt; a
# dismissed prompt silently reverts the radio and changes nothing, an
# allowed one connects myna:backend to whisper and restarts the daemon.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

P=backend-switch-$REL
S=shots/backend-switch
CHIP="speech model, choose another or open its settings"
SHARED_LIST="waitfor:Used by every setup that does not choose its own model"

assert_on "precondition: backend is parakeet" \
    'snap connections myna | grep -q "myna:backend.*myna-parakeet:provider"'

# A dismissed prompt reverts silently: the connection must not move.
shot --polkit cancel \
    waitfor:Diagnostics "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
    "click:$CHIP" "popclick:Change the Shared Model" "$SHARED_LIST" wait:1 key:Down wait:1 \
    "waitfor:Parakeet@$RADIO" shot:$S/01-general.png \
    "popclick:Whisper@$RADIO" "$PROMPT_DISMISSED" "waitfor:Parakeet, $CHIP" shot:$S/02-cancelled.png \
    || { echo "cancel run failed" >&2; exit 1; }
assert_on "cancel left backend on parakeet" \
    'snap connections myna | grep -q "myna:backend.*myna-parakeet:provider"'

# An allowed prompt switches: connection moves, daemon comes back active.
shot --polkit allow --monitor "$P" \
    waitfor:Diagnostics "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
    "click:$CHIP" "popclick:Change the Shared Model" "$SHARED_LIST" wait:1 key:Down wait:1 \
    "popclick:Whisper@$RADIO" \
    "$(poll 'snap connections myna | grep -q "myna:backend.*myna-whisper:provider"')" \
    "waitfor:Whisper, $CHIP" \
    shot:$S/03-switched.png "click:Back" "waitfor:Add Setup" \
    "tab:Diagnostics" "waittext:Diagnostic report=Onboarding:" shot:$S/04-diagnostics.png \
    || { echo "allow run failed" >&2; exit 1; }
assert_on "backend connected to whisper" \
    'snap connections myna | grep -q "myna:backend.*myna-whisper:provider"'
assert_soon "daemon active after switch" \
    'systemctl --user is-active -q snap.myna.myna.service'
suite_status
