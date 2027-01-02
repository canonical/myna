#!/bin/bash
# Submit one suite of the lab run at HEAD to Testflinger, wait for it, fetch its
# artifacts into tests/testflinger/out/SUITE and exit with its test status. The
# machine clones HEAD, so it must be pushed.
# Locally after `testflinger-cli login`; in CI with TESTFLINGER_CLIENT_ID and
# TESTFLINGER_SECRET_KEY set. A failed or interrupted run cancels the job so
# it does not hold the machine.
#
# Usage: submit.sh QUEUE[,QUEUE...] accuracy|continuity|suspend|npu|latency|gpu|soak|ab|probe|nvarm
# Several queues are alternatives, best first: a queue whose agents are all
# reserved or offline is skipped at once, a busy one after BUSY_WAIT_SECS,
# and a machine that fails to provision hands the job to the next. When none
# can take it the run fails within TOTAL_LIMIT_SECS naming each one's state.
# npu provisions TESTFLINGER_IMAGE, a noble OEM ISO URL. MYNA_NPU_KEYWORDS=1
# adds the keyword (distractor) tier, with keywords sent.
# soak and ab build the tree on the machine and measure it (soak.sh, ab.sh).
# They take their settings from TESTFLINGER_ENV, "NAME=value ..." for the
# suite's environment (SOAK_ENGINE, SOAK_HOURS, AB_A, ...), and TEST_SECS, the
# suite's own limit (OUTPUT_SECS: the quiet the job tolerates, TESTFLINGER_SKIP_PROVISION: keep the machine as the last job left it); the job's limit is that and half an hour more.
# DETACH=1 submits and leaves the job (for one longer than a hosted run);
# COLLECT_JOB=ID waits for such a job and fetches it.
# A job the lab accepted and then dropped (assigned, cleaned up, never ran
# the suite) is submitted again, up to DROP_TRIES times.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
QUEUES=${1:?usage: submit.sh QUEUE[,QUEUE...] SUITE}
SUITE=${2:?usage: submit.sh QUEUE SUITE}
# Continuity needs resolute: noble's realtime portal cannot map a snap's
# pids, so capture there is never realtime.
case $SUITE in
    accuracy) DISTRO=noble ;;
    continuity) DISTRO=resolute ;;
    suspend) DISTRO=resolute ;;
    npu) DISTRO=noble ;;
    latency) DISTRO=noble ;;
    gpu) DISTRO=noble ;;
    soak) DISTRO=noble ;;
    ab) DISTRO=noble ;;
    probe) DISTRO=noble ;;
    nvarm) DISTRO=noble ;;
    *) echo "unknown suite $SUITE" >&2; exit 2 ;;
esac
# Inside $HOME: the testflinger-cli snap cannot read /tmp.
WORK=$(mktemp -d -p "$HERE")
JOB=
FINISHED=
SLEEPER=
POLLER=
NOTES=()
cleanup() {
    trap - EXIT
    # A cancelled GitHub run SIGTERMs this script: kill the waiters, then
    # cancel the job so it does not queue on for the next team to wait behind.
    [ -z "$SLEEPER" ] || kill "$SLEEPER" 2>/dev/null || true
    [ -z "$POLLER" ] || kill "$POLLER" 2>/dev/null || true
    # One try: a cancelled run has seconds before the runner is killed.
    if [ -n "$JOB" ] && [ -z "$FINISHED" ]; then
        CANCEL_TRIES=1 cancel_job
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 143' TERM INT HUP

# Time limits, all in seconds and overridable so the tests take seconds.
# A queue that is the only one for its suite waits up to WAIT_LIMIT_SECS with
# no agent free: the job then has under 150 of the workflow's 240 minutes
# left, and the job's own global_timeout (180) no longer fits anyway. A
# sibling suite on the same machine can legitimately hold it for an hour.
# With several queues the whole search for a machine is capped at
# TOTAL_LIMIT_SECS, and a busy queue gets BUSY_WAIT_SECS before we move on.
WAIT_LIMIT_SECS=${WAIT_LIMIT_SECS:-5400}
BUSY_WAIT_SECS=${BUSY_WAIT_SECS:-600}
TOTAL_LIMIT_SECS=${TOTAL_LIMIT_SECS:-900}
POLL_SECS=${POLL_SECS:-30}
NOAGENT_SECS=${NOAGENT_SECS:-600}
NOAGENT_SINCE=
# poll can hang for hours after the job ended: this long after the job is
# complete or cancelled, it is stopped.
WATCH_SECS=${WATCH_SECS:-20}
POLL_GRACE_SECS=${POLL_GRACE_SECS:-60}

pause() { sleep "$1" & SLEEPER=$!; wait "$SLEEPER" || true; SLEEPER=; }

# Agent states of testflinger-cli: waiting is free; setup, provision,
# firmware_update, test, allocate and cleanup are a job running (it ends);
# reserve is a person holding the machine, offline and maintenance are down:
# none of those three frees up on its own.
# Sets FREE and BUSY, the counts, and STATES, "agent=state ..." for messages.
agent_states() {
    local json
    json=$(testflinger-cli queue-status "$1" --verbose --json) || return 1
    QJSON=$json
    FREE=$(jq '[.agents[] | select(.status == "waiting")] | length' <<<"$json")
    BUSY=$(jq '[.agents[] | select(.status | IN("setup", "provision", "firmware_update", "test", "allocate", "cleanup"))] | length' <<<"$json")
    STATES=$(jq -r '[.agents[] | "\(.name)=\(.status)"] | join(" ") | if . == "" then "no agents" else . end' <<<"$json")
}

# Prints the queue state and sets AHEAD.
queue_state() {
    agent_states "$QUEUE" || return 1
    RUNNING=$(jq -r '(.jobs_running[0] // empty) | "\(.job_id) since \(.created_at)"' <<<"$QJSON")
    AHEAD=$(jq --arg j "$JOB" '(.jobs_waiting | map(select(.job_id == $j))[0].created_at) as $mine
        | [.jobs_waiting[] | select(.created_at < $mine)] | length' <<<"$QJSON")
    echo "queue $QUEUE: $STATES, running: ${RUNNING:-none}, $(jq '.jobs_waiting | length' <<<"$QJSON") waiting, $AHEAD ahead of us"
}

# Returns 0 once the job left the waiting state, 1 when this queue cannot
# take it (the job is then cancelled), 2 when its status cannot be read.
wait_for_start() {
    local limit=$1 start=$SECONDS state bad=0 secs
    while :; do
        if state=$(testflinger-cli status "$JOB"); then bad=0; else state=unknown; bad=$((bad + 1)); fi
        [ "$bad" -lt 5 ] || { echo "::error::cannot read the status of job $JOB"; return 2; }
        case $state in waiting|unknown) ;; *) return 0 ;; esac
        secs=$((SECONDS - start))
        echo "job $JOB: waiting ${secs} s"
        if queue_state; then
            if [ "$FREE" = 0 ] && [ "$BUSY" = 0 ]; then
                # The only machine passes through reserve and maintenance
                # between two jobs: give it NOAGENT_SECS before giving up.
                [ -n "$NOAGENT_SINCE" ] || NOAGENT_SINCE=$SECONDS
                if [ "$MULTI" = 1 ] || [ $((SECONDS - NOAGENT_SINCE)) -ge "$NOAGENT_SECS" ]; then
                    NOTES+=("$QUEUE: no agent can take a job ($STATES)")
                    cancel_job
                    return 1
                fi
            else
                NOAGENT_SINCE=
            fi
            # With one queue, only a queue with nothing free gives up, since
            # a free agent starts the job within seconds.
            if [ "$secs" -ge "$limit" ] && { [ "$MULTI" = 1 ] || [ "$FREE" = 0 ]; }; then
                NOTES+=("$QUEUE: job not started after ${secs} s ($STATES; running: ${RUNNING:-none})")
                cancel_job
                return 1
            fi
        elif [ "$secs" -ge "$limit" ]; then
            NOTES+=("$QUEUE: job not started after ${secs} s (queue unreadable)")
            cancel_job
            return 1
        fi
        pause "$POLL_SECS"
    done
}

# Cancel the job and see that it took: a job cancelled while it was starting
# once stayed `test` on the only NVIDIA machine for over two hours. Asks again
# up to CANCEL_TRIES times, CANCEL_SECS apart, and says so when it still runs.
cancel_job() {
    local job=$JOB state=unknown n
    echo "cancelling job $job"
    rm -f "$HERE/out/$SUITE/job-id"
    JOB=
    for n in $(seq "${CANCEL_TRIES:-6}"); do
        testflinger-cli cancel "$job" || true
        state=$(testflinger-cli status "$job" 2>/dev/null) || state=unknown
        case $state in cancelled|complete|cancelled-*) return 0 ;; esac
        [ "$n" = "${CANCEL_TRIES:-6}" ] || pause "${CANCEL_SECS:-20}"
    done
    if [ "${CANCEL_TRIES:-6}" -gt 1 ]; then
        echo "::warning::job $job is still $state after ${CANCEL_TRIES:-6} cancels"
        NOTES+=("job $job is still $state after being cancelled: it may hold the machine")
    fi
}

# poll prints the job's output until it ends, but can hang for hours after:
# watch the state beside it and stop it once the job is over.
poll_job() {
    local state over=
    testflinger-cli poll "$JOB" &
    POLLER=$!
    while kill -0 "$POLLER" 2>/dev/null; do
        pause "$WATCH_SECS"
        state=$(testflinger-cli status "$JOB" 2>/dev/null) || continue
        case $state in
            complete|cancelled)
                [ -n "$over" ] || { over=1; pause "$POLL_GRACE_SECS"; }
                if kill -0 "$POLLER" 2>/dev/null; then
                    echo "job $JOB is $state but poll is still running: stopping it"
                    kill "$POLLER" 2>/dev/null || true
                fi
                ;;
        esac
    done
    wait "$POLLER" 2>/dev/null || true
    POLLER=
}

# The suite's own limit on the machine, under the job's global_timeout: a job
# the lab cannot cancel still ends there and frees the machine.
TEST_SECS=${TEST_SECS:-9000}
[ "$SUITE" != gpu ] || TEST_SECS=${TEST_SECS_GPU:-4800}
GLOBAL_SECS=$((TEST_SECS + 1800))
# The job's heartbeat echoes every 5 minutes, so the default holds for any length.
OUTPUT_SECS=${OUTPUT_SECS:-1200}
case $TEST_SECS$OUTPUT_SECS in *[!0-9]*) echo "::error::TEST_SECS and OUTPUT_SECS are seconds" >&2; exit 2 ;; esac
# Only plain words reach the machine's command line.
LAB_ENV=${TESTFLINGER_ENV:-}
if [ -n "$LAB_ENV" ] && ! grep -Eq '^[A-Z_][A-Z0-9_]*=[A-Za-z0-9_.,:/@+-]*( [A-Z_][A-Z0-9_]*=[A-Za-z0-9_.,:/@+-]*)*$' <<<"$LAB_ENV"; then
    echo "::error::TESTFLINGER_ENV is not NAME=value words: $LAB_ENV" >&2
    exit 2
fi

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
if [ "$SUITE" = gpu ] && [ -n "${TESTFLINGER_SKIP_PROVISION:-}" ]; then
    # Script iteration: keep the driver and session the last run installed.
    PROVISION="skip: true"
fi
if [ "$SUITE" = nvarm ] && [ -n "${TESTFLINGER_SKIP_PROVISION:-}" ]; then
    # A board already provisioned for a job of this suite: keep it.
    PROVISION="skip: true"
fi
if [ "$SUITE" = soak ] || [ "$SUITE" = ab ]; then
    # The build, models and toolchains of the last job stay on a machine kept
    # as it was (soak.sh and ab.sh find them and skip the work).
    [ -z "${TESTFLINGER_SKIP_PROVISION:-}" ] || PROVISION="skip: true"
fi
IFS=, read -r -a QUEUE_LIST <<<"$QUEUES"
MULTI=0
[ "${#QUEUE_LIST[@]}" -le 1 ] || MULTI=1
mkdir -p "$HERE/out/$SUITE"
START=$SECONDS
RAN=
# COLLECT_JOB=ID: a job submitted with DETACH=1, possibly hours ago by another
# run: wait for it here (COLLECT_SECS, default 5.5 h, under a hosted run's
# 6 h; the job is left running when that passes, never cancelled) and fetch
# its artifacts as if this run had submitted it.
if [ -n "${COLLECT_JOB:-}" ]; then
    JOB=$COLLECT_JOB
    FINISHED=1
    QUEUE=${QUEUES%%,*}
    COLLECT_BEGIN=$SECONDS
    while :; do
        state=$(testflinger-cli status "$JOB" 2>/dev/null) || state=unknown
        case $state in complete|cancelled) break ;; esac
        if [ $((SECONDS - COLLECT_BEGIN)) -ge "${COLLECT_SECS:-19800}" ]; then
            echo "::error::job $JOB is still $state after ${COLLECT_SECS:-19800} s: it keeps running; collect it again with the same id"
            exit 3
        fi
        echo "job $JOB: $state, $(date -Is)"
        pause "${COLLECT_POLL_SECS:-300}"
    done
    RESULTS=$(testflinger-cli results "$JOB" 2>/dev/null) || RESULTS='{}'
    RAN=$QUEUE
fi
DROP_TRIES=${DROP_TRIES:-2}
DROPS=0
qi=0
while [ -z "$RAN" ] && [ "$qi" -lt "${#QUEUE_LIST[@]}" ]; do
    QUEUE=${QUEUE_LIST[$qi]}
    qi=$((qi + 1))
    if [ "$MULTI" = 1 ]; then
        LIMIT=$((TOTAL_LIMIT_SECS - (SECONDS - START)))
        [ "$LIMIT" -le "$BUSY_WAIT_SECS" ] || LIMIT=$BUSY_WAIT_SECS
        [ "$LIMIT" -ge 0 ] || LIMIT=0
    else
        LIMIT=$WAIT_LIMIT_SECS
    fi
    # An unreadable queue is submitted to anyway: only a state we saw skips it.
    if agent_states "$QUEUE"; then
        echo "queue $QUEUE: $STATES"
        if [ "$FREE" = 0 ] && [ "$BUSY" = 0 ] && [ "$MULTI" = 0 ]; then
            # Submit anyway: wait_for_start gives the machine NOAGENT_SECS to come back.
            echo "queue $QUEUE has no agent that can take a job now ($STATES): waiting for one"
        elif [ "$FREE" = 0 ] && [ "$BUSY" = 0 ]; then
            NOTES+=("$QUEUE: no agent can take a job ($STATES)")
            continue
        fi
    fi
    sed -e "s/__TEST_SECS__/$TEST_SECS/" -e "s/__QUEUE__/$QUEUE/" -e "s|__PROVISION__|$PROVISION|" -e "s/__SUITE__/$SUITE/g" \
        -e "s/__COMMIT__/$COMMIT/" -e "s/__KEYWORDS__/${MYNA_NPU_KEYWORDS:-}/" \
        -e "s/__GLOBAL_SECS__/$GLOBAL_SECS/" -e "s/__OUTPUT_SECS__/$OUTPUT_SECS/" -e "s|__LAB_ENV__|$LAB_ENV|" "$HERE/job.yaml" > "$WORK/job.yaml"
    JOB=$(testflinger-cli submit --quiet "$WORK/job.yaml")
    echo "job $JOB: $SUITE on $QUEUE ($DISTRO)"
    # The workflow cancels this job if the runner kills us before the trap runs.
    echo "$JOB" > "$HERE/out/$SUITE/job-id"
    if [ -n "${DETACH:-}" ]; then
        # A hosted run lasts 6 h at most and cancels its job when it is cut
        # short: a longer job is submitted and left, and COLLECT_JOB gets it.
        rm -f "$HERE/out/$SUITE/job-id"
        echo "$JOB" > "$HERE/out/$SUITE/detached-job-id"
        FINISHED=1
        echo "::notice::job $JOB submitted detached on $QUEUE: collect it with COLLECT_JOB=$JOB"
        [ -z "${GITHUB_STEP_SUMMARY:-}" ] || echo "$SUITE job $JOB detached on $QUEUE (queue: $QUEUE)" >> "$GITHUB_STEP_SUMMARY"
        exit 0
    fi
    rc=0
    wait_for_start "$LIMIT" || rc=$?
    [ "$rc" != 2 ] || exit 1
    [ "$rc" = 0 ] || continue
    # poll exits 0 whatever the job did; the status is in the results.
    poll_job
    FINISHED=1
    RESULTS=$(testflinger-cli results "$JOB" 2>/dev/null) || RESULTS='{}'
    PSTATUS=$(jq -r '.provision_status // 0' <<<"$RESULTS")
    if [ "$PSTATUS" != 0 ]; then
        # The machine never ran our tests: another one may.
        NOTES+=("$QUEUE: provisioning failed (status $PSTATUS), job $JOB")
        FINISHED=
        JOB=
        # An install can take an hour to fail; the limit is on the search.
        START=$SECONDS
        continue
    fi
    # The lab sometimes takes a job, runs only its cleanup and calls it
    # complete: no test status at all, which a failing suite always has.
    if [ "$(jq -r '.test_status // "none"' <<<"$RESULTS")" = none ] \
        && [ "$(testflinger-cli status "$JOB" 2>/dev/null)" = complete ] && [ "$DROPS" -lt "$DROP_TRIES" ]; then
        DROPS=$((DROPS + 1))
        NOTES+=("$QUEUE: job $JOB was dropped by the lab (complete, no test status), submitted again")
        echo "::warning::${NOTES[-1]}"
        FINISHED=
        JOB=
        qi=$((qi - 1))
        continue
    fi
    RAN=$QUEUE
    break
done
if [ -z "$RAN" ]; then
    echo "::error::no queue could take the $SUITE job: $(IFS=';'; echo "${NOTES[*]}")"
    exit 1
fi
if testflinger-cli artifacts --filename "$HERE/out/$SUITE/artifacts.tgz" "$JOB"; then
    tar -xzf "$HERE/out/$SUITE/artifacts.tgz" -C "$HERE/out/$SUITE" || true
fi
MACHINE=$(cat "$HERE/out/$SUITE/artifacts/machine" 2>/dev/null || echo unknown)
LINE="$SUITE ran on $MACHINE (queue $RAN, job $JOB)"
[ "${#NOTES[@]}" = 0 ] || LINE="$LINE after: $(IFS=';'; echo "${NOTES[*]}")"
echo "$LINE"
[ -z "${GITHUB_STEP_SUMMARY:-}" ] || echo "$LINE" >> "$GITHUB_STEP_SUMMARY"
STATUS=$(jq -r '.test_status // "none"' <<<"$RESULTS")
echo "test_status: $STATUS"
[ "$STATUS" = 0 ]
