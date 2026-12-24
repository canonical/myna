#!/usr/bin/env bash
# snapshot: bare
# desktops: kde
# shard: 29
# What a person sees in onboarding while the network under the model install
# misbehaves, and that Install works afterwards. The network is shaped from
# the host, on the VM's tap device (LXD's rate limit for a slow link, an
# nftables drop for a cut): nothing inside the guest is touched, so snapd,
# the store client and Settings meet the fault as they would on a real link.
# The model's blob is withheld from the VM's seeded snapd cache so the
# download is real. What snapd does is the same on every desktop, so one that
# has the shard time runs it.
#
#   slow:   a slow link that still moves bytes reads "Downloading ..." with a
#           percentage, never "Waiting for the store"
#   cut:    the link is dropped mid-download: the page says it waits for the
#           store, then, after the tracker's stall time, to check the
#           connection, offers Cancel and not Install, and claims no failure;
#           the link comes back after a stall: snapd resumes and the install
#           finishes, or it gave the download up and the page says the model
#           failed, why, and offers Install, which runs to Done
#   never:  the link is dropped and stays down: the page says so as above,
#           then, when snapd gives up (it does, minutes in), that the model
#           failed, why, and offers Install; no change is left running and
#           with the link restored Install runs to Done
#
# The cases are two suites of about six minutes each, so neither sets the
# shard floor: this one runs slow-cut, onboarding-faults-never the other.
# E2E_FAULT_CASES=slow-cut,never runs both here; E2E_FAULT_LIMIT is the slow
# link's rate (default 8Mbit).
set -uo pipefail
: "${E2E_FAULT_CASES:=slow-cut}"
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"
# Steps here wait on downloads for up to 25 minutes.
E2E_STEP_LIMIT=1800

P=onboarding-faults-$REL
S=shots/onboarding-faults
STATE=myna-shot/cancel-state.sh
STEP=./cancel-state.sh
LIMIT=${E2E_FAULT_LIMIT:-8Mbit}
# The tracker's Waiting (10 s without a byte) and Stuck (twelve times that).
WAITING_AFTER=25
STUCK_AFTER=135

wanted() { [ -z "${E2E_FAULT_CASES:-}" ] || [[ ",$E2E_FAULT_CASES," == *",$1,"* ]]; }

# The host's end of the VM's network device.
TAP=$(lxc query "/1.0/instances/$VM/state" | python3 -c '
import json, sys
nets = json.load(sys.stdin)["network"]
print(next(v["host_name"] for k, v in nets.items() if k != "lo" and v.get("host_name")))')
[ -n "$TAP" ] || { echo "FAIL: no tap device for $VM" >&2; exit 1; }
FAULT=e2e_fault_${TAP//[^a-zA-Z0-9]/_}
echo "shaping $VM on $TAP"

link_cut() {
    sudo nft add table netdev "$FAULT" &&
        sudo nft add chain netdev "$FAULT" c "{ type filter hook ingress device \"$TAP\" priority -500 ; policy accept ; }" &&
        sudo nft add rule netdev "$FAULT" c drop
}
link_back() { sudo nft delete table netdev "$FAULT" 2>/dev/null || true; }
link_slow() { lxc config device override "$VM" eth0 limits.ingress="$LIMIT" limits.egress="$LIMIT" >/dev/null 2>&1 ||
    lxc config device set "$VM" eth0 limits.ingress="$LIMIT" limits.egress="$LIMIT" >/dev/null; }
link_full() { lxc config device set "$VM" eth0 limits.ingress= limits.egress= >/dev/null 2>&1 || true; }
trap 'kill $limiter ${cutter:-} 2>/dev/null; link_back; link_full' EXIT

# shellcheck disable=SC2016 # expands in the VM
on 'sudo sh -c '\''mkdir -p /var/cache/e2e-held
big=$(ls -S /var/cache/e2e-blobs | head -1)
[ -n "$big" ] || exit 0
mv /var/cache/e2e-blobs/$big /var/cache/e2e-held/
rm -f /var/lib/snapd/cache/$big
echo "withheld $big ($(stat -c %s /var/cache/e2e-held/$big) bytes)"'\'''
# Limited once Myna's own install is over: it pulls the GNOME runtime, which
# is no part of what is under test.
(
    until on "$STATE finished 'Install \"myna\" snap'"; do sleep 1; done
    link_slow
    echo "network limited to $LIMIT"
) &
limiter=$!

start_steps=(
    "waitfor:Next@$BTN" "click:Next@$BTN" "waitfor:Install all components"
    "click:Install all components" "gone:Install all components"
)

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

# The store as the VM reaches it.
STORE_CHECK='curl -s -o /dev/null --max-time 6 https://api.snapcraft.io/v2/snaps/info/core'

# The cut at the first 30 MB of a download, held for HOLD seconds, or until
# the page's run says so (HOLD `signal`: it writes out/link-back), run beside
# the shot that reads the page.
cut_when_moving() {
    (
        on "$STATE wait-change myna-parakeet 900" >/dev/null || exit 1
        on "$STATE wait-bytes 30000000 900" >/dev/null || exit 1
        link_cut
        echo "link cut at $(date +%T)"
        if [ "$1" = signal ]; then
            for _ in $(seq 1800); do
                on 'test -e myna-shot/out/link-back' && break
                sleep 1
            done
        else
            sleep "$1"
        fi
        link_back
        link_full
        echo "link back at $(date +%T)"
    ) &
    cutter=$!
}

if wanted slow-cut; then
    echo "== case slow-cut"
    cut_when_moving $((STUCK_AFTER + 15))
    # After minutes without a link snapd either resumes the download or gives
    # it up. Either is fine; a page that offers Install must say it failed,
    # and Install must run to Done.
    shot --polkit allow \
        "${start_steps[@]}" \
        "sh:$STEP wait-change myna-parakeet 900" "sh:$STEP wait-bytes 10000000 900" \
        "waitfor:Downloading speech-to-text model" "shot:$S/slow-1-downloading.png" \
        "gone:Waiting for the store" "gone:Still waiting for the store" \
        "wait:$WAITING_AFTER" "waitfor:Waiting for the store" "shot:$S/cut-2-waiting.png" \
        "gone:Install all components" \
        "wait:$((STUCK_AFTER - WAITING_AFTER))" \
        "waitfor:Still waiting for the store" "waitfor:Cancel@$BTN" "shot:$S/cut-3-stuck.png" \
        "gone:Install all components" \
        "retry:1500:Done@$BTN|Install all components=Installing the speech-to-text model failed" \
        "burst:$P-retry:10:1500:How to dictate" \
        "waitfor:Done@$BTN" "shot:$S/cut-5-done.png" \
        || { echo "FAIL: slow-cut: the run"; FAILED=1; }
    wait "$cutter" 2>/dev/null
    assert_state "slow-cut: the link is whole again" "$STORE_CHECK"
    assert_on "slow-cut: the model is installed" "snap list myna-parakeet"
    assert_on "slow-cut: its component is installed" \
        "snap components myna-parakeet | grep -q 'model-parakeet-int8.*installed'"
    assert_on "slow-cut: no change is left running" "$STATE wait-idle 60"
    on "$STATE reset" || echo "NOTE: slow-cut: the machine could not be reset"
    # The next case downloads the model again, not from this one's cache.
    on 'sudo find /var/lib/snapd/cache -type f -size +100M -delete'
    link_slow
fi

if wanted never; then
    echo "== case never"
    base=$(on "$STATE top-id" | tr -d '\r')
    on 'rm -f myna-shot/out/link-back'
    cut_when_moving signal
    shot --polkit allow \
        "${start_steps[@]}" \
        "sh:$STEP wait-change myna-parakeet 900" "sh:$STEP wait-bytes 30000000 900" \
        "wait:$WAITING_AFTER" "waitfor:Waiting for the store" \
        "wait:$((STUCK_AFTER - WAITING_AFTER))" "waitfor:Still waiting for the store" \
        "waitfor:Cancel@$BTN" "gone:Install all components" "shot:$S/never-1-stuck.png" \
        "burst:$P-down:5:600:Install all components" \
        "waitfor:Installing the speech-to-text model failed" "waitfor:Check your internet connection" \
        "gone:Cancel@$BTN" "shot:$S/never-2-failed.png" \
        "sh:! curl -s -o /dev/null --max-time 6 https://api.snapcraft.io/v2/snaps/info/core" \
        "sh:$STEP wait-idle 120" "sh:$STEP undone $(printf '%q' "$base")" \
        "sh:touch out/link-back" "sh:sleep 8" \
        "sh:sudo sh -c 'cp /var/cache/e2e-held/* /var/lib/snapd/cache/ 2>/dev/null; true'" \
        "click:Install all components" "gone:Install all components" \
        "burst:$P-retry:10:1500:How to dictate" \
        "waitfor:Done@$BTN" "shot:$S/never-5-done.png" \
        || { echo "FAIL: never: the run"; FAILED=1; }
    wait "$cutter" 2>/dev/null
    assert_state "never: the link is back" "$STORE_CHECK"
    assert_on "never: the model is installed" "snap list myna-parakeet"
    assert_on "never: its component is installed" \
        "snap components myna-parakeet | grep -q 'model-parakeet-int8.*installed'"
    assert_on "never: no change is left running" "$STATE wait-idle 60"
fi

on "$STATE dump faults-summary" || true
suite_status
