#!/bin/bash
# Submit one suite of the lab run at HEAD to Testflinger, wait for it, fetch its
# artifacts into tests/testflinger/out/SUITE and exit with its test status. The
# machine clones HEAD, so it must be pushed.
# Locally after `testflinger-cli login`; in CI with TESTFLINGER_CLIENT_ID and
# TESTFLINGER_SECRET_KEY set. A failed or interrupted run cancels the job so
# it does not hold the machine.
#
# Usage: submit.sh QUEUE accuracy|continuity|npu
# npu provisions TESTFLINGER_IMAGE, a noble OEM ISO URL.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
QUEUE=${1:?usage: submit.sh QUEUE SUITE}
SUITE=${2:?usage: submit.sh QUEUE SUITE}
# Continuity needs resolute: noble's realtime portal cannot map a snap's
# pids, so capture there is never realtime.
case $SUITE in
    accuracy) DISTRO=noble ;;
    continuity) DISTRO=resolute ;;
    npu) DISTRO=noble ;;
    *) echo "unknown suite $SUITE" >&2; exit 2 ;;
esac
# Inside $HOME: the testflinger-cli snap cannot read /tmp.
WORK=$(mktemp -d -p "$HERE")
JOB=
FINISHED=
BG=
cleanup() {
    trap - EXIT
    # A cancelled GitHub run SIGTERMs this script: kill the waiter, then
    # cancel the job so it does not queue on for the next team to wait behind.
    [ -z "$BG" ] || kill "$BG" 2>/dev/null || true
    if [ -n "$JOB" ] && [ -z "$FINISHED" ]; then
        echo "cancelling job $JOB"
        testflinger-cli cancel "$JOB" || true
    fi
    rm -f "$HERE/out/$SUITE/job-id"
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 143' TERM INT HUP

# Waiting longer than this with no agent free fails the run: the job then
# has under 150 of the workflow's 240 minutes left, and the job's own
# global_timeout (180) no longer fits anyway. A sibling suite on the same
# machine can legitimately hold it for an hour.
WAIT_LIMIT_MIN=${WAIT_LIMIT_MIN:-90}
POLL_SECS=${POLL_SECS:-300}

pause() { sleep "$1" & BG=$!; wait "$BG"; }

# Prints the queue state and sets AVAILABLE, RUNNING and AHEAD.
queue_state() {
    local json
    json=$(testflinger-cli queue-status "$QUEUE" --verbose --json) || return 1
    AVAILABLE=$(jq '[.agents[] | select(.status == "waiting")] | length' <<<"$json")
    RUNNING=$(jq -r '(.jobs_running[0] // empty) | "\(.job_id) since \(.created_at)"' <<<"$json")
    AHEAD=$(jq --arg j "$JOB" '(.jobs_waiting | map(select(.job_id == $j))[0].created_at) as $mine
        | [.jobs_waiting[] | select(.created_at < $mine)] | length' <<<"$json")
    jq -r --arg a "$AHEAD" '"queue \(.queue): \(.agents | length) agents ("
        + ([.agents[] | .status] | group_by(.) | map("\(length) \(.[0])") | join(", "))
        + "), running: " + (.jobs_running[0] | if . then "\(.job_id) since \(.created_at)" else "none" end)
        + ", \(.jobs_waiting | length) waiting, \($a) ahead of us"' <<<"$json"
}

wait_for_start() {
    local start=$SECONDS state bad=0 mins
    while :; do
        if state=$(testflinger-cli status "$JOB"); then bad=0; else state=unknown; bad=$((bad + 1)); fi
        [ "$bad" -lt 5 ] || { echo "::error::cannot read the status of job $JOB"; return 1; }
        case $state in waiting|unknown) ;; *) return 0 ;; esac
        mins=$(((SECONDS - start) / 60))
        echo "job $JOB: waiting ${mins} min"
        if queue_state && [ "$AVAILABLE" = 0 ] && [ "$mins" -ge "$WAIT_LIMIT_MIN" ]; then
            echo "::error::queue $QUEUE has no free agent after ${mins} min; running job: ${RUNNING:-none}. Not ours: ask its owner to clear it."
            return 1
        fi
        pause "$POLL_SECS"
    done
}

COMMIT=$(git -C "$HERE" rev-parse HEAD)
PROVISION="distro: $DISTRO"
if [ "$SUITE" = npu ]; then
    # Never keep the install: npu-prepare.sh changes the kernel and apt
    # pockets of a shared machine.
    PROVISION="url: ${TESTFLINGER_IMAGE:?npu needs TESTFLINGER_IMAGE, a noble OEM ISO URL}"
    # Iterating on prepare/suite scripts: keep what the last run left, which
    # saves the 14 minute install. A first run still needs the image.
    [ -z "${TESTFLINGER_SKIP_PROVISION:-}" ] || PROVISION="skip: true"
fi
sed -e "s/__QUEUE__/$QUEUE/" -e "s|__PROVISION__|$PROVISION|" -e "s/__SUITE__/$SUITE/g" \
    -e "s/__COMMIT__/$COMMIT/" "$HERE/job.yaml" > "$WORK/job.yaml"
JOB=$(testflinger-cli submit --quiet "$WORK/job.yaml")
echo "job $JOB: $SUITE on $QUEUE ($DISTRO)"
# The workflow cancels this job if the runner kills us before the trap runs.
mkdir -p "$HERE/out/$SUITE"
echo "$JOB" > "$HERE/out/$SUITE/job-id"

wait_for_start
# poll exits 0 whatever the job did; the status is in the results.
testflinger-cli poll "$JOB" &
BG=$!
wait "$BG"
FINISHED=1
mkdir -p "$HERE/out/$SUITE"
if testflinger-cli artifacts --filename "$HERE/out/$SUITE/artifacts.tgz" "$JOB"; then
    tar -xzf "$HERE/out/$SUITE/artifacts.tgz" -C "$HERE/out/$SUITE" || true
fi
STATUS=$(testflinger-cli results "$JOB" | jq -r '.test_status // "none"')
echo "test_status: $STATUS"
[ "$STATUS" = 0 ]
