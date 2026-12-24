#!/usr/bin/env bash
# snapshot: bare
# desktops: kde
# shard: 23
# Cancel in onboarding's model install really stops snapd, read from snapd and
# the disk and never from Settings: every change of the model ends Undone (or
# Error, when the download was cut), the model is not installed, no new change
# appears or runs after it and no byte lands on the disk. The model's blob is
# withheld from the VM's seeded snapd cache so the download is real, and the
# VM's network is limited (LXD limits.ingress) once Myna itself is installed,
# so Cancel always meets a download under way: no retries, no race with a fast
# link. Cases: Cancel between two changes (a `snap` wrapper holds the helper
# for a while before the model's install, so there is no change to abort), at
# the model's change before its first byte, and mid-download of the model.
# Closing the wizard and killing Settings mid-download leave the install going
# (a root helper that outlives both): E2E_CANCEL_OBSERVE=1 writes down how, with
# nothing asserted. What snapd does is the same on every desktop, so one that
# has the shard time runs it.
# At the end the network is let go and Install works again to Done.
#
# What snapd keeps on purpose is named in out/cancel-*.txt: the .partial
# of an interrupted download, which it resumes from; nothing else of the model
# may be under /var/lib/snapd/snaps.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"
# Steps here wait on downloads for up to 25 minutes.
E2E_STEP_LIMIT=1800

P=onboarding-cancel-$REL
S=shots/onboarding-cancel
STATE=myna-shot/cancel-state.sh
# The same script as a shot step sees it: they run in ~/myna-shot.
STEP=./cancel-state.sh
LIMIT=${E2E_CANCEL_LIMIT:-8Mbit}

# The model's blob out of the seed: the largest one.
# shellcheck disable=SC2016 # expands in the VM
on 'sudo sh -c '\''mkdir -p /var/cache/e2e-held
big=$(ls -S /var/cache/e2e-blobs | head -1)
[ -n "$big" ] || exit 0
mv /var/cache/e2e-blobs/$big /var/cache/e2e-held/
rm -f /var/lib/snapd/cache/$big
echo "withheld $big ($(stat -c %s /var/cache/e2e-held/$big) bytes)"'\'''
# Limited once Myna's own install is over: it pulls the 650 MB GNOME runtime,
# which is no part of what is under test.
(
    until on "$STATE finished 'Install \"myna\" snap'"; do sleep 1; done
    lxc config device override "$VM" eth0 limits.ingress="$LIMIT" limits.egress="$LIMIT" >/dev/null
    echo "network limited to $LIMIT"
) &
limiter=$!
trap 'kill $limiter 2>/dev/null; lxc config device set "$VM" eth0 limits.ingress= limits.egress= >/dev/null 2>&1' EXIT

# What snapd and the disk did, every 3 s, for the whole run (--monitor of
# shot.sh would wait for the root helper to exit, which is what a red run
# is about).
# shellcheck disable=SC2016 # expands in the VM
on 'setsid -f sh -c '"'"'while :; do echo "$(date +%T) $(snap changes 2>/dev/null | tail -1 | cut -c1-120) | $(myna-shot/cancel-state.sh sizes)"; sleep 3; done >> myna-shot/out/cancel-sampler.log 2>&1'"'"' </dev/null >/dev/null 2>&1'

# The Install button's press up to a change under way, shared by the cases.
start_steps=(
    "waitfor:Next@$BTN" "click:Next@$BTN" "waitfor:Install all components"
    "click:Install all components" "gone:Install all components"
)

# E2E_CANCEL_CASES=early,middle runs only those cases (and skips the
# closing, killing and Install-again parts): for proving one case red.
wanted() { [ -z "${E2E_CANCEL_CASES:-}" ] || [[ ",$E2E_CANCEL_CASES," == *",$1,"* ]]; }

# assert_state DESCRIPTION COMMAND: like assert_on, and says what the VM said
# when it fails.
assert_state() {
    local said
    if said=$(on "$2" 2>&1); then
        echo "PASS: $1"
    else
        echo "FAIL: $1"
        printf '%s\n' "$said" | sed 's/^/    /'
        FAILED=1
    fi
}

# assert_stopped NAME BASE: nothing of the model is left or still coming.
assert_stopped() {
    local name=$1 base=$2
    assert_state "$name: the helper and its change are gone" "$STATE wait-idle 120"
    on "$STATE dump $name-after" || true
    assert_state "$name: the model is not installed, no change is unfinished, only a .partial may stay" \
        "$STATE nothing-left"
    assert_state "$name: every change of the model ended Undone or Error" "$STATE undone $(printf '%q' "$base")"
    assert_state "$name: no new change and no byte on the disk for 45 s" "$STATE quiet 45"
    on "$STATE dump $name-quiet" || true
    # Whatever this case left running does not leak into the next one.
    on "$STATE reset" || echo "NOTE: $name: the machine could not be reset"
}

# cancel_case NAME WAIT [quick]: Install, WAIT in the VM, press Cancel (at
# once with `quick`: the gap it presses in is short, and the state is dumped
# after).
cancel_case() {
    wanted "$1" || return 0
    local name=$1 wait=$2 quick=${3:-} base before
    before="sh:$STEP dump $name-before"
    [ -z "$quick" ] || before="sh:true"
    echo "== case $name"
    base=$(on "$STATE top-id" | tr -d '\r')
    # The model's install is its own change: it is the newest one after BASE.
    shot --polkit allow \
        "${start_steps[@]}" \
        "sh:$wait" "waitfor:Cancel@$BTN" "shot:$S/$name-1-installing.png" \
        "$before" \
        "click:Cancel@$BTN" "shot:$S/$name-2-cancelling.png" \
        "waitfor:Install all components" "shot:$S/$name-3-offered-again.png" \
        || { echo "FAIL: $name: the run"; FAILED=1; }
    assert_stopped "$name" "$base"
}

# A gap before the model's install: the helper's next command waits, so
# Cancel finds no change of the model to abort.
on 'sudo sh -c "mv /usr/bin/snap /usr/bin/snap.real; install -m 755 myna-shot/snap-gap.sh /usr/bin/snap"' \
    || { echo "FAIL: the snap wrapper"; FAILED=1; }
cancel_case between "for _ in \$(seq 3000); do [ -e /run/e2e-gap ] && exit 0; sleep 0.3; done; exit 1" quick
on 'sudo sh -c "mv /usr/bin/snap.real /usr/bin/snap; rm -f /run/e2e-gap"'

cancel_case early "$STEP wait-change myna-parakeet 300"
cancel_case middle "$STEP wait-bytes 30000000 600"

# What closing the wizard and killing Settings do to the install: observed,
# not asserted. The change belongs to snapd and runs under a root helper.
leave_case() {
    wanted "$1" || return 0
    local name=$1 how=$2 base
    echo "== case $name"
    base=$(on "$STATE top-id" | tr -d '\r')
    # No --monitor: shot.sh then waits for the root helper, which is the point.
    shot --polkit allow \
        "${start_steps[@]}" \
        "sh:$STEP wait-bytes 30000000 600" "waitfor:Cancel@$BTN" \
        "sh:$STEP dump $name-before" \
        "$how" \
        || echo "NOTE: $name: the shot run ended with the window"
    on "$STATE dump $name-gone" || true
    sleep 60
    on "$STATE dump $name-60s-later" || true
    echo "OBSERVED $name: $(on "$STATE running" | tr -d '\r' | head -3 | tr '\n' ';') | newest change: $(on "$STATE top-id" | tr -d '\r') (was $base) | bytes (snaps cache): $(on "$STATE sizes" | tr -d '\r')"
    on "$STATE reset" || echo "NOTE: $name: the machine could not be reset"
}
if [ -n "${E2E_CANCEL_OBSERVE:-}" ]; then
    leave_case closed "click:Close@$BTN"
    # shellcheck disable=SC2016 # expands in the shot's shell
    leave_case killed 'sh:pkill -KILL -u $USER -x myna-config'
fi

if [ -z "${E2E_CANCEL_CASES:-}" ]; then
    # Install again after the Cancels, on a whole network (snapd downloads
    # the component again: it does not take one from its cache): onboarding
    # runs to Done on a machine the Cancels left clean.
    lxc config device set "$VM" eth0 limits.ingress= limits.egress= >/dev/null
    shot --polkit allow \
        "${start_steps[@]}" \
        "burst:$P-again:5:900:How to dictate" \
        "waitfor:Done@$BTN" "shot:$S/10-done.png" \
        || { echo "FAIL: Install again after Cancel did not reach Done"; FAILED=1; }
    assert_on "after Cancel and Install again: the model is installed" "snap list myna-parakeet"
    assert_on "its component is installed" "snap components myna-parakeet | grep -q 'model-parakeet-int8.*installed'"
    assert_on "myna:backend is connected to it" \
        'snap connections myna | grep -E "myna:backend[[:space:]]+myna-parakeet:provider" | grep -q .'
    assert_on "no change is left running" "$STATE wait-idle 60"
    assert_on "no .partial is left once an install succeeded" \
        '! sudo find /var/lib/snapd/snaps -maxdepth 1 -name "*.partial" | grep -q .'
fi

on "$STATE dump summary" || true
suite_status
