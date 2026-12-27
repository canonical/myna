#!/usr/bin/env bash
# The backends the E2E suites test, for e2e.yml's `backends` job. Writes to
# GITHUB_OUTPUT channel=, the channel the suites refresh the backends to, and
# branch=, the backends this pull request built itself, whose snaps and the
# components the suites install it leaves in BRANCH_DIR (default
# branch-backends) for the job to hand to the e2e jobs.
#
# main and tags wait for snaps.yml to release the commit's backends
# (latest/edge/main, latest/edge). Nothing else publishes, so a pull request
# from this repository or a landing branch takes from its snaps run every backend that run built
# (inputs that differ from main's) and main's revision of the rest; a fork's
# pull request has no snaps run here and gets main's with a notice, as does a
# manual run from a branch. Empty where nothing publishes (the VM's store edge
# snaps stay, and the summary says so). Where a commit's backends should
# exist and do not (a failed snaps run), the job fails: older backends tested
# in their place read as a product failure in an unrelated suite. The job is
# evaluated again on a re-run, so a green snaps re-run is picked up.
#
# APPEAR_TRIES (default 60) polls POLL_SECS (default 20) apart wait for the
# commit's snaps run to exist: 20 minutes, since it can queue behind the pool.
#
# Reads GH_TOKEN, GITHUB_REPOSITORY, SHA, BRANCH, REF_TYPE, UPGRADE
# (the upgrade_channel input), FORK (true on a fork's pull request) and
# PUBLISH (the SNAP_PUBLISH variable), and MODE. A branch's channel is main's
# whatever its snaps run builds, so MODE=plan answers channel= at once for the
# jobs that start the shards, and MODE=build, in a job of its own, waits for
# that run and leaves the branch's builds (branch=) for the shards to fetch
# just before the suites that sideload them (ci-late.sh). main and tags
# publish: their channel is known only once released, so `plan` waits for it
# and `build` has nothing to do. Unset, MODE=plan and build in one.
set -euo pipefail

BACKENDS="parakeet whisper funasr nemotron indicconformer text translation piper"
MODE=${MODE:-both}

say() { echo "backends: $1" | tee -a "$GITHUB_STEP_SUMMARY"; }
channel() { echo "channel=$1" >> "$GITHUB_OUTPUT"; }
store_only() { say "$1, store latest/edge"; channel ""; exit 0; }
fail() {
    say "$1"
    echo "::error title=INCONCLUSIVE e2e::$1; no suite ran. Re-run the failed jobs once snaps is green."
    exit 1
}

if [ -n "$UPGRADE" ]; then say "upgrade run, the suite refreshes itself"; channel ""; exit 0; fi
# The branches snaps.yml does not run for.
case $BRANCH in dependabot/*|bump-pins) store_only "snaps does not run for $BRANCH" ;; esac
BUILT=''
if [ "$FORK" = true ]; then
    # A fork's pushes run its own workflows: this repository holds no snaps
    # run, so no build, of its commit.
    say "fork: its backends are not built here, main's backends"
    echo "::notice title=e2e backends::a fork's pull request is tested with main's backends (latest/edge/main), not its own"
    CHANNEL=latest/edge/main
elif [ "$PUBLISH" != true ]; then
    store_only "this repository does not publish"
fi

# The suites take the amd64 BACKENDS from the store; the myna and diarization
# snaps are built here. Waits for the build jobs of the commit's snaps run,
# which release them (on main and tags) or build them (elsewhere); sets id.
# Publishing, it waits for myna's too: onboarding installs it from the
# channel, and Settings warns when it is not the commit's.
wait_built() {
    local waited=$BACKENDS event=()
    # A manual run of main's commit may have released it elsewhere.
    [ "$1" != publish ] || { waited="$waited myna"; event=(--event push); }
    names=$(for s in $waited; do echo "build ($s, amd64)"; done | jq -Rnc '[inputs]')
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
        if ! id=$(gh run list -R "$GITHUB_REPOSITORY" --workflow snaps.yml --commit "$SHA" "${event[@]}" \
            --json databaseId --jq '.[0].databaseId // empty'); then
            id=''
        elif [ -z "$id" ]; then
            # The run is created after the event that asks for it (a push, a
            # dispatch) reaches Actions, and queues behind the pool: wait for
            # it to appear, not for a verdict.
            [ "$i" -lt "${APPEAR_TRIES:-60}" ] || fail "no snaps run for $SHA after $((${APPEAR_TRIES:-60} * ${POLL_SECS:-20} / 60)) minutes"
        elif state=$(gh run view "$id" -R "$GITHUB_REPOSITORY" --json status,jobs --jq "$verdict"); then
            [ "$state" = wait ] || break
        else
            state='wait'
        fi
        sleep "${POLL_SECS:-20}"
    done
    [ "$state" = success ] || fail "snaps run $id did not $1 ($state)"
    say "snaps run $id $1 the backends of $SHA"
}

# The components of a backend that the e2e jobs sideload, one list for
# snaps.yml (which uploads only these) and the fetch below.
components() { "$(dirname "${BASH_SOURCE[0]}")/ci-components.sh" "$1"; }

# Each backend snaps run $id built from this branch's inputs (it builds those
# that differ from main's, and uploads them), with its components, into
# BRANCH_DIR. myna-text is the tree's own build in e2e.yml.
fetch_branch_builds() {
    local out=${BRANCH_DIR:-branch-backends} s c p pids snap version raw
    pids=""
    mkdir -p "$out"
    raw=$(mktemp -d)
    # Downloaded side by side: one after another they were 12 minutes.
    for s in $BACKENDS; do
        [ "$s" != text ] || continue
        gh run download "$id" -R "$GITHUB_REPOSITORY" -n "snap-$s-amd64" -D "$raw/$s" >&2 &
        pids="$pids $s:$!"
    done
    for p in $pids; do
        wait "${p#*:}" || fail "cannot download snap-${p%%:*}-amd64 of snaps run $id"
    done
    for s in $BACKENDS; do
        [ "$s" != text ] || continue
        snap=$(find "$raw/$s" -maxdepth 1 -name "myna-${s}_*.snap" | head -1)
        if [ -z "$snap" ]; then
            rm -rf "${raw:?}/$s"
            continue
        fi
        for c in $(components "$s"); do
            [ -f "$raw/$s/myna-$s+$c.comp" ] || fail "the branch build of myna-$s lacks its $c component"
            mv "$raw/$s/myna-$s+$c.comp" "$out/"
        done
        mv "$snap" "$out/"
        version=${snap##*/myna-"$s"_}
        say "myna-$s: branch build ${version%_amd64.snap}"
        BUILT="$BUILT${BUILT:+ }$s"
        rm -rf "${raw:?}/$s"
    done
    rm -rf "$raw"
    echo "branch=$BUILT" >> "$GITHUB_OUTPUT"
}

# A release tag releases to edge, main to edge/main; no other branch
# publishes. A pull request's own backends, and those of a landing branch or
# one run by hand, are what its snaps run built; main's
# stand in for the rest. Without them a branch that changes a backend
# is tested against main's build of it.
if [ -n "${CHANNEL:-}" ]; then
    [ "$MODE" != build ] || exit 0
elif [ "$REF_TYPE" = tag ]; then
    [ "$MODE" != build ] || exit 0
    wait_built publish
    CHANNEL=latest/edge
    echo "own=true" >> "$GITHUB_OUTPUT"
elif [ "$BRANCH" = main ]; then
    [ "$MODE" != build ] || exit 0
    wait_built publish
    CHANNEL=latest/edge/main
    echo "own=true" >> "$GITHUB_OUTPUT"
else
    CHANNEL=latest/edge/main
    if [ "$MODE" = plan ]; then
        # Which of main's backends the branch replaces is known only after its
        # builds: the build checks what main's channel holds of the rest.
        say "branch: main's backends, the branch's own builds follow"
        channel "$CHANNEL"
        exit 0
    fi
    wait_built build
    fetch_branch_builds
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
whose=''
[ "$CHANNEL" != latest/edge/main ] || whose="main's "
stale=''
for s in $BACKENDS; do
    [[ " $BUILT " != *" $s "* ]] || continue
    read -r rev served <<< "$(jq -r --arg s "myna-$s" \
        '.results[] | select(.name == $s and .result == "download") | "\(.snap.revision) \(.["effective-channel"])"' <<< "$reply")"
    say "myna-$s: ${whose}rev ${rev:-none} ($CHANNEL${served:+$([ "$served" = "$CHANNEL" ] || echo ", served from $served")})"
    [ "${served:-}" = "$CHANNEL" ] || stale="$stale myna-$s"
done
[ -z "$stale" ] || fail "$CHANNEL does not hold:$stale"
channel "$CHANNEL"
