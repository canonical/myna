#!/usr/bin/env bash
# The channel the E2E suites refresh the backends to, written to
# GITHUB_OUTPUT as channel=, for e2e.yml's `backends` job: latest/edge/main
# once snaps.yml has released main's commit there, and main's backends for any
# other branch, which snaps.yml builds but never publishes (so a pull
# request's backend changes are not under test here). Empty where nothing
# publishes (the VM's store edge snaps stay, and the summary says so). Where
# something should have published and did not, the job fails: older backends
# tested in its place read as a product failure in an unrelated suite. The job
# is evaluated again on a re-run, so a green snaps re-run is picked up.
#
# Reads GH_TOKEN, GITHUB_REPOSITORY, SHA, BRANCH, REF_TYPE, UPGRADE (the
# upgrade_channel input), FORK (true on a fork's pull request) and PUBLISH
# (the SNAP_PUBLISH variable).
set -euo pipefail

BACKENDS="parakeet whisper funasr nemotron indicconformer text translation piper"

say() { echo "backends: $1" | tee -a "$GITHUB_STEP_SUMMARY"; }
channel() { echo "channel=$1" >> "$GITHUB_OUTPUT"; }
store_only() { say "$1, store latest/edge"; channel ""; exit 0; }
fail() {
    say "$1"
    echo "::error title=INCONCLUSIVE e2e::$1; no suite ran. Re-run the failed jobs once snaps is green."
    exit 1
}

if [ -n "$UPGRADE" ]; then say "upgrade run, the suite refreshes itself"; channel ""; exit 0; fi
if [ "$FORK" = true ]; then store_only fork; fi
if [ "$PUBLISH" != true ]; then store_only "this repository does not publish"; fi
# The branches snaps.yml does not run for.
case $BRANCH in dependabot/*|bump-pins) store_only "snaps does not run for $BRANCH" ;; esac

# The suites take the amd64 BACKENDS from the store; the myna and diarization
# snaps are built here. Waits for the build jobs of the commit's snaps run,
# which release them.
wait_published() {
    names=$(for s in $BACKENDS; do echo "build ($s, amd64)"; done | jq -Rnc '[inputs]')
    # shellcheck disable=SC2016 # a jq program: its $b and $n are jq's
    verdict="$names as \$names"'
      | [.jobs[] | select(.name as $n | $names | index($n))] as $b
      | if ($b | length) > 0 and all($b[]; .status == "completed")
        then (if all($b[]; .conclusion == "success") then "success"
              else "failure: " + ([$b[] | select(.conclusion != "success") | .name] | join(", ")) end)
        elif .status == "completed" then "failure: no backend was built"
        else "wait" end'
    # Polled for 88 minutes, inside the job's timeout whatever the API takes, so
    # a timeout still says why. An API error over that hour is waited out, not
    # taken for a verdict.
    state=wait id=''
    for i in $(seq 270); do
        [ "$SECONDS" -lt 5280 ] || break
        if ! id=$(gh run list -R "$GITHUB_REPOSITORY" --workflow snaps.yml --commit "$SHA" --event push \
            --json databaseId --jq '.[0].databaseId // empty'); then
            id=''
        elif [ -z "$id" ]; then
            # The push event can reach Actions after the pull request's.
            [ "$i" -lt 15 ] || fail "no snaps run for $SHA"
        elif state=$(gh run view "$id" -R "$GITHUB_REPOSITORY" --json status,jobs --jq "$verdict"); then
            [ "$state" = wait ] || break
        else
            state='wait'
        fi
        sleep 20
    done
    [ "$state" = success ] || fail "snaps run $id did not publish ($state)"
    say "snaps run $id published the backends of $SHA"
}

# A release tag releases to edge, main to edge/main; no other branch
# publishes, so it gets main's.
if [ "$REF_TYPE" = tag ]; then
    wait_published
    CHANNEL=latest/edge
elif [ "$BRANCH" = main ]; then
    wait_published
    CHANNEL=latest/edge/main
else
    say "$BRANCH does not publish: main's backends"
    CHANNEL=latest/edge/main
fi

# What the store serves on that channel, asked as snapd asks (the public info
# API does not list branches). An empty branch is served by its parent, and
# says so in effective-channel.
request=$(for s in $BACKENDS; do
    jq -n --arg s "myna-$s" --arg c "$CHANNEL" \
        '{action: "download", "instance-key": $s, name: $s, channel: $c}'
done | jq -sc '{context: [], actions: ., fields: ["revision"]}')
reply=$(curl --fail --silent --show-error --retry 5 \
    -H 'Snap-Device-Series: 16' -H 'Snap-Device-Architecture: amd64' \
    -H 'Content-Type: application/json' -d "$request" \
    https://api.snapcraft.io/v2/snaps/refresh)
stale=''
for s in $BACKENDS; do
    read -r rev served <<< "$(jq -r --arg s "myna-$s" \
        '.results[] | select(.name == $s and .result == "download") | "\(.snap.revision) \(.["effective-channel"])"' <<< "$reply")"
    say "myna-$s $CHANNEL rev ${rev:-none}${served:+$([ "$served" = "$CHANNEL" ] || echo " (served from $served)")}"
    [ "${served:-}" = "$CHANNEL" ] || stale="$stale myna-$s"
done
[ -z "$stale" ] || fail "$CHANNEL does not hold:$stale"
channel "$CHANNEL"
