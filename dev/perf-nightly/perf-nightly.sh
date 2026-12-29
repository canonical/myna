#!/usr/bin/env bash
# Nightly perf gate on chug: fetch main, build the release client, then run
# dev/perf_gate.py under the exclusive perf-gate lock with the CPU governor on
# performance (restored afterwards). The verdict lands in
# $ROOT/results/latest.json, which ~/myna-plan/nightly.py reads over ssh.
#
# Exit 0 when a verdict was recorded (green, red or refused by the gate); 3 when
# the corpus is missing (it is never downloaded from here); 1 when the run
# itself broke (fetch, build, lock, gate crash), so `systemctl --user --failed`
# shows it. latest.json says which in either case.
set -euo pipefail

ROOT=${PERF_NIGHTLY_ROOT:-$HOME/myna-perf-nightly}
URL=${PERF_NIGHTLY_URL:-https://github.com/canonical/myna.git}
LOCK=${PERF_GATE_LOCK:-$HOME/perf-gate.lock}
LOCK_WAIT=${PERF_NIGHTLY_LOCK_WAIT:-10800}
# The language detector measured with: the 7 s (onnx3) export, which is what ships.
GUARD=${PERF_NIGHTLY_GUARD:-$HOME/.cache/myna/models/whisper-base-lid-onnx-onnx3}
# The one detector build the baseline is judged with: perf_gate.guard_stamp's
# hash of that directory. Any other bytes under the same name are refused
# before the cargo build, not after a 20 minute measurement.
GUARD_STAMP=${PERF_NIGHTLY_GUARD_STAMP:-d83b291899e62aa7}
UNFIT_RETRIES=${PERF_NIGHTLY_UNFIT_RETRIES:-3}
UNFIT_SLEEP=${PERF_NIGHTLY_UNFIT_SLEEP:-1200}

export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
mkdir -p "$ROOT/results" "$ROOT/tmp"
export TMPDIR=$ROOT/tmp CARGO_TARGET_DIR=$ROOT/target
TREE=$ROOT/tree
RUN=$ROOT/results/run.json
LATEST=$ROOT/results/latest.json
rm -f "$RUN"

record() { # status reason: a verdict the gate could not write itself
  python3 -I - "$1" "$2" "$LATEST" "$(git -C "$TREE" rev-parse --short HEAD 2>/dev/null || echo unknown)" <<'PY'
import json, sys, time
status, reason, out, rev = sys.argv[1:]
json.dump(
    {"status": status, "reason": reason, "rev": rev, "host": "chug",
     "when": time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime())},
    open(out, "w"), indent=2)
PY
}

# The hourly backup runs at hh:00, and an attempt that meets it is thrown away
# whole: start only when the last clean run's length fits before the next
# hour, else wait for hh:03.
clear_the_hour() {
  local estimate now until_hour
  estimate=$(cat "$ROOT/results/attempt-seconds" 2>/dev/null || echo "${PERF_NIGHTLY_EST_S:-2400}")
  now=$(date +%s)
  until_hour=$((3600 - now % 3600))
  if [ "$until_hour" -lt $((estimate + 120)) ]; then sleep $((until_hour + 180)); fi
}

# `perf-nightly.sh measure` is the part that runs under the exclusive lock.
if [ "${1:-}" = measure ]; then
  governors=$(for f in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do echo "$f $(<"$f")"; done)
  restore_governors() {
    while read -r f g; do echo "$g" | sudo -n tee "$f" >/dev/null || true; done <<<"$governors"
  }
  trap restore_governors EXIT
  sudo -n cpupower frequency-set -g performance >/dev/null
  cd "$TREE"
  # Other work on this machine (Charles' hourly restic backup, a lab VM, a
  # compile) moves the numbers, and a red from load is worse than none. Sample
  # every process over 40% CPU that is not the gate's own while it runs; a
  # run that saw one is thrown away, history row included, and redone.
  sampler() {
    set +e +o pipefail # an empty grep is the quiet case, not an error
    while :; do
      # top's second sample is CPU over the last 2 s; ps's pcpu is a lifetime
      # average, which a brand-new pgrep inflates past any threshold.
      top -bc -n 2 -d 2 -w 512 |
        awk '/^top -/{n++} n==2 && $1 ~ /^[0-9]+$/ && $9+0>40 {c=""; for(i=12;i<=NF;i++) c=c" "$i; print $9, $1 c}' |
        grep -vE "perf_gate|myna.server|myna-desktop|myna-bench|myna.benchmarker|perf stat|perf_session|pipewire|wireplumber|ibus|dbus|Xvfb|gtk|python3? -I|myna transcribe|/release/myna|make perf-gate|top -bc|awk" |
        sed "s/^/$(date +%T) /" | cut -c1-170 >>"$1"
    done
  }
  history=$ROOT/results/perf-history.jsonl
  attempt=$ROOT/results/perf-history.attempt.jsonl
  foreign=$ROOT/results/foreign.txt
  exec_rc=0
  for try in $(seq "${PERF_NIGHTLY_ATTEMPTS:-3}"); do
    clear_the_hour
    while systemctl --user is-active --quiet backup.service; do sleep 20; done
    began=$(date +%s)
    cp -f "$history" "$attempt" 2>/dev/null || : >"$attempt"
    : >"$foreign"
    sampler "$foreign" &
    samp=$!
    exec_rc=0
    make perf-gate PERF_GATE_ARGS="--bin-dir $CARGO_TARGET_DIR/release --guard-model $GUARD \
      ${PERF_GATE_EXTRA:-} --history $attempt --result $RUN --label nightly-$(date +%F)" || exec_rc=$?
    kill "$samp" 2>/dev/null || true
    wait "$samp" 2>/dev/null || true
    case "${PERF_GATE_EXTRA:-}" in
      *--update-baseline*) cp -f "$TREE/dev/perf-baseline-chug.json" "$ROOT/results/perf-baseline-chug.updated.json" ;;
    esac
    if [ ! -s "$foreign" ]; then
      echo $(($(date +%s) - began)) >"$ROOT/results/attempt-seconds"
      [ -f "$attempt" ] && mv -f "$attempt" "$history"
      exit "$exec_rc"
    fi
    cp -f "$foreign" "$ROOT/results/foreign-$(date +%F)-try$try.txt"
    rm -f "$RUN" "$attempt"
    sleep 60
  done
  python3 -I - "$RUN" "${PERF_NIGHTLY_ATTEMPTS:-3}" <<'PY'
import json, sys, time
out, n = sys.argv[1:]
json.dump(
    {"status": "refused", "reason": f"foreign load in all {n} attempts (see results/foreign-*.txt): not judged",
     "host": "chug", "when": time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime())},
    open(out, "w"), indent=2)
PY
  exit 0
fi

step=start
trap 'rc=$?; [ -z "${mine:-}" ] || rm -f "$WANT"; [ $rc -eq 0 ] || { [ -s "$RUN" ] || record error "failed at: $step (exit $rc)"; }; exit $rc' EXIT

# The corpus lives beside the tree, which is thrown away and made again from
# the fetched commit each night: nothing hand-edited in it (a rebaseline's
# dev/perf-baseline-chug.json, a stray build) can stop a checkout.
CORPUS=$ROOT/corpus
if [ ! -e "$CORPUS" ] && [ -d "$TREE/corpus" ] && [ ! -L "$TREE/corpus" ]; then
  mv "$TREE/corpus" "$CORPUS"
fi

# Never download the corpus from here: make perf-gate would fetch FLEURS when it
# is missing. Refuse (exit 3, "not fit") until someone seeds it on purpose.
if [ ! -s "$CORPUS/perf-src/manifest.json" ]; then
  trap - EXIT
  record refused "the FLEURS corpus is missing ($CORPUS/perf-src): seed it once with make perf-gate in a checkout, then move its corpus/ there"
  exit 3
fi

# A bare mirror of main, cloned again when it cannot be fetched or checked out
# (a damaged pack made the old clone fail every night).
step="fetch $URL"
MIRROR=$ROOT/mirror.git
fresh_tree() {
  rm -rf "$TREE"
  git -C "$MIRROR" worktree prune
  git -C "$MIRROR" worktree add -q --detach "$TREE" refs/nightly/main
}
mirror_up() {
  git -C "$MIRROR" fetch -q --no-prune origin +main:refs/nightly/main && fresh_tree
}
if ! { [ -d "$MIRROR" ] && mirror_up; }; then
  rm -rf "$MIRROR" "$TREE"
  git clone -q --bare "$URL" "$MIRROR"
  step="check out main"
  mirror_up
fi
ln -s "$CORPUS" "$TREE/corpus"

step="check the language guard"
have=$(cd "$TREE/dev" && python3 -I -c 'import sys; sys.path.insert(0, "."); from pathlib import Path; import perf_gate; print(perf_gate.guard_stamp(Path(sys.argv[1]))["sha256"])' "$GUARD" 2>/dev/null || echo missing)
if [ "$have" != "$GUARD_STAMP" ]; then
  trap - EXIT
  record refused "the language guard $GUARD hashes to $have, not the pinned $GUARD_STAMP: restore that export or re-baseline and change PERF_NIGHTLY_GUARD_STAMP"
  exit 3
fi

# Build under the shared lock: heavy, but it must not disturb a measurement.
step="cargo build --release (waiting up to ${LOCK_WAIT}s for the lock)"
flock -s -w "$LOCK_WAIT" "$LOCK" bash -c 'cd "$1/client" && cargo build --release -q -p myna-cli -p myna-desktop' _ "$TREE"

attempt=1
while :; do
  step="waiting for a start that clears the hour"
  clear_the_hour
  step="perf gate (waiting up to ${LOCK_WAIT}s for the lock)"
  rc=0
  # An exclusive waiter says so first: flock is not FIFO, so streams of
  # shared holders (the lab refresh's VMs) would starve it; they wait on this file.
  WANT=${LOCK%.lock}.want-x
  mine=
  if [ ! -e "$WANT" ]; then echo "perf-nightly: nightly perf gate" >"$WANT" && mine=1; fi
  flock -E 99 -w "$LOCK_WAIT" -x "$LOCK" "$0" measure || rc=$?
  [ -z "$mine" ] || rm -f "$WANT"
  if [ "$rc" -eq 99 ]; then
    record skipped "the perf-gate lock was held for ${LOCK_WAIT}s"
    exit 1
  fi
  step="the gate wrote no result (exit $rc)"
  [ -s "$RUN" ] || exit 1
  # A busy or powersave machine refuses to be judged: wait it out, a few times.
  if [ "$rc" -eq 3 ] && grep -q 'the machine is not fit' "$RUN" && [ "$attempt" -lt "$UNFIT_RETRIES" ]; then
    attempt=$((attempt + 1))
    rm -f "$RUN"
    sleep "$UNFIT_SLEEP"
    continue
  fi
  break
done

cp "$RUN" "$LATEST"
python3 -I -c 'import json,sys; print(json.dumps(json.load(open(sys.argv[1]))))' "$LATEST" >>"$ROOT/results/runs.jsonl"
step=finished
