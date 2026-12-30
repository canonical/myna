#!/usr/bin/env bash
# snapshot: installed
# shard: 19
# fresh-install: myna-parakeet
# A Model Settings backend setting applies through one pkexec prompt: a dismissed
# prompt (pkexec 126) reverts the row silently and writes nothing; an
# allowed one lands in snapd's config for the connected backend. Parakeet is
# installed afresh from the build under test, so its install hook runs: the
# idle-unload row exists only for a key that hook sets.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

P=model-settings-$REL
S=shots/model-settings
# The connected backend's snap name (myna-whisper, myna-parakeet, ...).
BACKEND=$(on 'snap connections myna | sed -n "s/^.*myna:backend[[:space:]]\+\(myna-[a-z]*\):provider.*$/\1/p"')
[ -n "$BACKEND" ] || { echo "no backend connected" >&2; exit 1; }
echo "connected backend: $BACKEND"
OLD=$(on "sudo snap get -d $BACKEND | jq -r 'first(.. .\"sleep-idle-seconds\"? // empty)'")
echo "old sleep-idle-seconds = $OLD"
NEW=450
[ "$OLD" = 450 ] && NEW=425

# "Unload when idle (seconds)" is the Runtime entry row for package.sleep-idle-seconds.
ROW="Unload when idle (seconds)"

# Model Settings (As spoken editor, Model control) loads from snapd after it
# shows; its rows scroll.
OPEN_ROW=("waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" "click:speech model, choose another or open its settings" "popclick:Model Settings" "waitfor:$ROW@text" "scrollat:550,700#8" "waitfor:$ROW@text")

# Cancel: the row reverts silently, snapd keeps the old value.
shot --polkit cancel \
    waitfor:Diagnostics "${OPEN_ROW[@]}" shot:$S/01-model.png \
    "click:$ROW@text" "key:ctrl+a" "type:$NEW" key:Return "$PROMPT_DISMISSED" "waittext:$ROW@text=$OLD" shot:$S/02-cancelled.png \
    || { echo "cancel run failed" >&2; exit 1; }
assert_on "cancel wrote nothing" \
    "sudo snap get -d $BACKEND | jq -e '[.. .\"sleep-idle-seconds\"? // empty] | index($NEW) == null' >/dev/null"

# Allow: the value lands in snapd.
shot --polkit allow --monitor "$P" \
    waitfor:Diagnostics "${OPEN_ROW[@]}" \
    "click:$ROW@text" "key:ctrl+a" "type:$NEW" key:Return \
    "$(poll "sudo snap get -d $BACKEND | jq -e '[.. .\"sleep-idle-seconds\"? // empty] | index($NEW) != null'")" \
    shot:$S/03-applied.png \
    || { echo "allow run failed" >&2; exit 1; }
assert_on "new value landed in snapd" \
    "sudo snap get -d $BACKEND | jq -e '[.. .\"sleep-idle-seconds\"? // empty] | index($NEW) != null' >/dev/null"
suite_status
