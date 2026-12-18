#!/bin/bash
# What snapd and the disk say about an install, read from snapd's socket and
# the filesystem and never from Settings. Runs in the e2e VM as the autologin
# user (sudo for root's view). The onboarding-cancel suite drives it.
#
#   running              id, status, summary of every unfinished change
#   wait-change PATTERN [SECONDS]
#                        until an unfinished change's summary matches PATTERN
#   wait-bytes N [SECONDS]
#                        until an unfinished change has downloaded N bytes in
#                        one task (snapd's own progress)
#   finished PATTERN     succeeds once a finished change's summary matches PATTERN
#   wait-idle [SECONDS]  until no change is unfinished and no `snap` command runs
#   top-id               the highest change id snapd has
#   sizes                bytes in /var/lib/snapd/snaps and in the cache
#   dump LABEL           everything below into out/cancel-LABEL.txt
#   quiet SECONDS        FAIL when, for SECONDS, a change appears, a change
#                        runs, or a byte lands on the disk
#   undone BASE          FAIL when a change of the model newer than BASE
#                        finished any way but Undone, Hold or Error. One
#                        aborted in its first task can read Done: it passes
#                        only if no task that fetches or installs ran
#   reset                abort what runs, wait for it, remove the model: the next
#                        case starts from a clean machine whatever this one did
#   nothing-left         FAIL when the model is installed, a change is
#                        unfinished, or a .snap or .comp of it, or a
#                        .partial of anything else, is under
#                        /var/lib/snapd/snaps; the model's own .partial,
#                        snapd's resumable download, is named
set -uo pipefail
SNAPD="sudo curl -s --unix-socket /run/snapd.socket"
MODEL_SNAP=${MODEL_SNAP:-myna-parakeet}
SNAPS=${SNAPS_DIR:-/var/lib/snapd/snaps}
OUT=${OUT_DIR:-$HOME/myna-shot/out}
mkdir -p "$OUT"

changes_json() { $SNAPD "http://localhost/v2/changes?select=all"; }

py() { python3 -I -c "$1" "${@:2}"; }

running() {
    changes_json | py '
import json, sys
for c in json.load(sys.stdin)["result"]:
    if not c.get("ready"):
        print(c["id"], c["status"], c["kind"], c["summary"])'
}

top_id() {
    changes_json | py '
import json, sys
ids = [int(c["id"]) for c in json.load(sys.stdin)["result"]]
print(max(ids) if ids else 0)'
}

# id, task kind, status, done/total of every task of an unfinished change
tasks() {
    changes_json | py '
import json, sys
for c in json.load(sys.stdin)["result"]:
    if c.get("ready"):
        continue
    for t in c.get("tasks", []):
        p = t.get("progress", {})
        print(c["id"], t["kind"], t["status"], "%s/%s" % (p.get("done"), p.get("total")), t["summary"])'
}

wait_change() {
    local end=$((SECONDS + ${2:-600})) line
    while [ $SECONDS -lt $end ]; do
        line=$(running | grep -E -- "$1" | head -1)
        [ -z "$line" ] || { echo "change: $line"; return 0; }
        sleep 0.3
    done
    echo "no change matching $1 appeared" >&2
    return 1
}

finished() {
    changes_json | py '
import json, re, sys
pattern = re.compile(sys.argv[1])
sys.exit(0 if any(c.get("ready") and pattern.search(c["summary"]) for c in json.load(sys.stdin)["result"]) else 1)' "$1"
}

wait_bytes() {
    local end=$((SECONDS + ${2:-900})) best
    while [ $SECONDS -lt $end ]; do
        best=$(changes_json | py '
import json, sys
best = (0, "")
for c in json.load(sys.stdin)["result"]:
    if c.get("ready"):
        continue
    for t in c.get("tasks", []):
        done = t.get("progress", {}).get("done", 0)
        if t["status"] == "Doing" and "ownload" in t["summary"] and done > best[0]:
            best = (done, t["summary"])
print("%d %s" % best)')
        if [ "${best%% *}" -ge "$1" ]; then echo "bytes: $best"; return 0; fi
        sleep 0.3
    done
    echo "no download reached $1 bytes" >&2
    return 1
}

# shellcheck disable=SC2009 # pgrep -f would match its own shell
snap_commands() { ps -eo pid,user,args | grep -E '(^| )snap (install|remove|connect|set|abort|refresh)' | grep -v grep; }

wait_idle() {
    local end=$((SECONDS + ${1:-300}))
    while [ $SECONDS -lt $end ]; do
        if [ -z "$(running)" ] && [ -z "$(snap_commands)" ]; then return 0; fi
        sleep 1
    done
    echo "still busy:" >&2; running >&2; snap_commands >&2
    return 1
}

sizes() {
    local snaps cache
    snaps=$(sudo du -sb /var/lib/snapd/snaps 2>/dev/null | cut -f1)
    cache=$(sudo du -sb /var/lib/snapd/cache 2>/dev/null | cut -f1)
    echo "${snaps:-0} ${cache:-0}"
}

dump() {
    local f=$OUT/cancel-$1.txt
    {
        echo "== $(date +%T) $1"
        echo "-- snap changes"; snap changes 2>&1 | tail -8
        echo "-- unfinished changes"; running
        echo "-- unfinished tasks"; tasks
        echo "-- snap commands"; snap_commands
        echo "-- snap list ($MODEL_SNAP)"; snap list "$MODEL_SNAP" 2>&1
        echo "-- components"; snap components "$MODEL_SNAP" 2>&1
        echo "-- /var/lib/snapd/snaps"; sudo ls -la /var/lib/snapd/snaps
        echo "-- /var/lib/snapd/cache"; sudo ls -la /var/lib/snapd/cache
        echo "-- sizes (snaps cache)"; sizes
    } >> "$f" 2>&1
}

undone() {
    changes_json | py '
import json, sys
base, model = int(sys.argv[1]), sys.argv[2]
def held(c):
    """Done in name: its tasks were put on Hold before any did the work."""
    work = [t for t in c.get("tasks", []) if t["kind"].startswith(("download-", "mount-", "link-"))]
    return c["status"] == "Done" and work and all(t["status"] == "Hold" for t in work)
bad = [c for c in json.load(sys.stdin)["result"]
       if int(c["id"]) > base and model in c["summary"]
       and c["status"] not in ("Undone", "Hold", "Error") and not held(c)]
for c in bad:
    print("change", c["id"], "ended", c["status"], c["summary"])
    for t in c.get("tasks", []):
        print("  ", t["status"], t["kind"])
sys.exit(1 if bad else 0)' "$1" "$MODEL_SNAP"
}

quiet() {
    local seconds=$1 base before after bad=0 top end
    base=$(top_id)
    end=$((SECONDS + seconds))
    before=$(sizes)
    while [ $SECONDS -lt $end ]; do
        top=$(top_id)
        if [ "$top" -gt "$base" ]; then
            echo "a new change $top appeared after the install went quiet (baseline $base)"; running; bad=1; break
        fi
        if [ -n "$(running)" ]; then echo "a change runs on:"; running; bad=1; break; fi
        sleep 1
    done
    after=$(sizes)
    if [ "$before" != "$after" ]; then
        echo "bytes landed on the disk while quiet: $before -> $after (snaps cache)"; bad=1
    fi
    return $bad
}

nothing_left() {
    local bad=0 found
    if snap list "$MODEL_SNAP" >/dev/null 2>&1; then echo "$MODEL_SNAP is installed"; bad=1; fi
    if [ -n "$(running)" ]; then echo "a change is unfinished:"; running; bad=1; fi
    # snapd keeps the bytes of an interrupted download, of the snap or of its
    # component, as a .partial to resume it: the one file of the model that
    # may stay, and `quiet` holds it to not growing.
    found=$(sudo find "$SNAPS" -maxdepth 1 \( -name "$MODEL_SNAP*" -o -name '*.partial' \) \
        ! -name "${MODEL_SNAP}_*.snap.partial" ! -name "$MODEL_SNAP+*.comp.partial" 2>/dev/null)
    if [ -n "$found" ]; then echo "left in $SNAPS: $found"; bad=1; fi
    sudo find "$SNAPS" -maxdepth 1 -name '*.partial' -printf 'kept by snapd to resume: %p, %s bytes\n'
    return $bad
}

reset() {
    local id
    for id in $(running | awk '{print $1}'); do
        $SNAPD -X POST -d '{"action":"abort"}' "http://localhost/v2/changes/$id" >/dev/null
    done
    wait_idle 300 || true
    if snap list "$MODEL_SNAP" >/dev/null 2>&1; then sudo snap remove --purge "$MODEL_SNAP" >/dev/null 2>&1 || true; fi
    # The partial snapd kept would make the next case resume from its bytes.
    sudo find "$SNAPS" -maxdepth 1 \( -name "${MODEL_SNAP}_*.snap.partial" -o -name "$MODEL_SNAP+*.comp.partial" \) -delete
    wait_idle 120
}

cmd=${1:-}; shift || true
case $cmd in
    running) running ;;
    tasks) tasks ;;
    wait-change) wait_change "$@" ;;
    wait-bytes) wait_bytes "$@" ;;
    finished) finished "$@" ;;
    wait-idle) wait_idle "$@" ;;
    top-id) top_id ;;
    sizes) sizes ;;
    dump) dump "$@" ;;
    quiet) quiet "$@" ;;
    undone) undone "$@" ;;
    nothing-left) nothing_left ;;
    reset) reset ;;
    *) sed -n '2,25p' "$0" >&2; exit 2 ;;
esac
