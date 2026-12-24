#!/usr/bin/env bash
# snapshot: installed
# shard: 19
# requires: E2E_MYNA_SNAP
# Diagnostics names component drift and its report is safe to paste in a
# public issue. The trigger: a store Parakeet older than word timings left a
# file's speakers unlabelled without a word.
#
#   1. a Files setup of the person's own that labels speakers on Parakeet,
#      and a vocabulary word, are stored; the daemon publishes what each
#      connected model says it does (Features) on an explicit scan request
#   2. the Diagnostics tab names the myna snap and Parakeet with version,
#      revision and channel, and Parakeet's word timings and vocabulary;
#      a Parakeet that does not say it times words is a warning naming it,
#      and, the images carrying no speaker identification, so is that
#   3. the report names the channel this Settings installs from, and a
#      warning names Parakeet exactly when it follows another (CI's
#      backends follow the branch's)
#   4. the report carries no setup name, vocabulary word, home path or user
#      name in a path
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
S=shots/diagnostics-drift
REPORT=diagnostics-drift-report.txt
SETUP='{"id":"interviews","name":"Therapy notes for Siobhan","kind":"file","model":{"provider":"myna-parakeet"},"speaker_labels":true,"outputs":[{"sink":{"kind":"type"}}]}'
FEATURES="busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Features | jq -r .data"

dict() { on "$LIB; $1"; }
step() { echo "-- $1. $2"; }

step 1 "a setup that labels speakers on Parakeet, and a vocabulary word"
on 'mkdir -p myna-shot/out' >/dev/null 2>&1
assert_soon "the daemon is up" "$LIB && wait_until 60 dictation_state_is idle"
assert_on "the setup and the vocabulary are stored" \
    "$EDIT add '$SETUP' set vocabulary \"['Oyelaran']\""
assert_on "an on-demand scan publishes model capabilities" \
    "busctl --user call com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation ScanModelEngines"
assert_soon "the daemon publishes what Parakeet says it does" \
    "$FEATURES | jq -e '.speech[] | select(.provider == \"myna-parakeet\" and .answered)'"
on "$FEATURES > myna-shot/out/features.json" >/dev/null 2>&1
TIMED=$(on "$FEATURES | jq -r '.speech[] | select(.provider == \"myna-parakeet\") | .timestamps'" 2>/dev/null)
echo "Parakeet says timestamps: ${TIMED:-?}"

step 2 "Diagnostics names the builds, what Parakeet does and what is missing"
WARN_TIMINGS=()
case $TIMED in
    null) WARN_TIMINGS=("waitfor:does not say whether it gives word timings") ;;
    false) WARN_TIMINGS=("waitfor:gives no word timings") ;;
esac
shot tab:Diagnostics "waittext:Diagnostic report=Features" \
    "waitfor:Speaker identification is not installed" "${WARN_TIMINGS[@]}" \
    shot:$S/01-drift.png "savetext:Diagnostic report=$REPORT" \
    || { echo "FAIL: the Diagnostics tab"; FAILED=1; }
assert_on "the report names myna with its revision (and the channel it follows)" \
    "grep -Eq '^ +Version +[^ ]+ \\(rev [0-9x]+(, [a-z]+/[a-z]+(/[a-z0-9-]+)?)?\\)' myna-shot/out/$REPORT"
assert_on "the report names Parakeet with its revision and channel" \
    "grep -Eq '^  myna-parakeet [^ ]+ \\(rev [0-9x]+, [a-z]+/[a-z]+.*\\) - Connected' myna-shot/out/$REPORT"
assert_on "the report says what Parakeet does" \
    "grep -Eq '^ +Features +word timings (yes|no|not reported), vocabulary (yes|no)$' myna-shot/out/$REPORT"
assert_on "the report names the missing speaker identification" \
    "grep -q 'Speaker identification is not installed' myna-shot/out/$REPORT"

step 3 "the report names the channel and a snap that follows another"
# The binary's flavour (run-suite.sh's E2E_SNAP_FLAVOUR) picks the channel.
FLAVOUR=${E2E_SNAP_FLAVOUR:-edge}
CHANNEL=$(awk -v f="$FLAVOUR" '$1 == f {print $2}' "$(dirname "$0")/../../client/myna-control/data/snap-channels")
[ -n "$CHANNEL" ] || { echo "FAIL: data/snap-channels has no $FLAVOUR flavour"; FAILED=1; }
assert_on "the report names $CHANNEL as the channel it installs from" \
    "grep -Eq '^ +Snap channel +$CHANNEL\$' myna-shot/out/$REPORT"
# snap list cuts the Tracking column ("latest/edge/..."); a sideload has none.
TRACKING=$(on "snap info myna-parakeet | awk '\$1 == \"tracking:\" {print \$2}'" 2>/dev/null)
TRACKING=${TRACKING:--}
echo "Parakeet follows: ${TRACKING:-?}"
case $TRACKING in
    "$CHANNEL" | -) assert_on "no warning names a channel" \
        "! grep -q 'another channel than' myna-shot/out/$REPORT" ;;
    *) assert_on "a warning names Parakeet on $TRACKING" \
        "grep -Eq 'myna-parakeet \\($TRACKING\\).* another channel than $CHANNEL' myna-shot/out/$REPORT" ;;
esac

step 4 "the report is safe to paste publicly"
# The VM's user is "ubuntu", also the desktop's name: only as a path.
for secret in Therapy Siobhan Oyelaran /home/ubuntu /ubuntu/; do
    assert_on "the report does not carry '$secret'" "! grep -q '$secret' myna-shot/out/$REPORT"
done
suite_status
