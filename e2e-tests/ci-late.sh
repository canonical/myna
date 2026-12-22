#!/usr/bin/env bash
# The branch's own backend builds, for run-suite.sh (E2E_LATE_INPUTS) to take
# just before the first suite that installs backends: the shards start while
# snaps.yml still builds them, and the suites that need no backend run in the
# meantime. Waits for this run's `backends-build` job (e2e.yml), which leaves
# the artifact `backends-meta` (what it built) and, for a branch that built
# any, `branch-backends`; prints the E2E_* variables that name them, one
# NAME=VALUE a line on stdout (the progress goes to stderr).
#
# It also waits for the tree's myna snap (the `myna-snap` job), so a shard's
# own setup overlaps its build. LATE_BACKENDS=0 (an upgrade run) leaves the
# backends out.
#
# Reads GH_TOKEN, GITHUB_REPOSITORY, GITHUB_RUN_ID and E2E_ZH_DIR (where the
# translation snap goes); LATE_DIR (default ci-late) is where it downloads.
set -euo pipefail

DIR=${LATE_DIR:-ci-late}
API=repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID
say() { echo "ci-late: $*" >&2; }
# The API answers 502 now and then, most often on a long job list: retry.
ghr() {
    local try
    for try in 1 2 3 4 5 6; do
        gh api "$@" && return 0
        say "gh api $1 failed, try $try of 6"
        sleep $((try * 5))
    done
    return 1
}

# An artifact of this run and this attempt: a re-run keeps the earlier
# attempt's artifacts under the same run id until the new job replaces them,
# and one of those listed, then deleted, answered 404 on download.
attempt_start=$(ghr "$API/attempts/${GITHUB_RUN_ATTEMPT:-1}" --jq .run_started_at)
newest_id() {
    ghr "$API/artifacts?name=$1&per_page=30" --paginate \
        --jq ".artifacts[] | select(.expired == false and .created_at >= \"$attempt_start\") | [.created_at, .id] | @tsv" \
        | sort | tail -1 | cut -f2
}

# wait_for ARTIFACT JOB: until this attempt has an ARTIFACT, failing when JOB
# (the one that makes it) ended without one: an artifact exists once its job
# succeeded.
wait_for() {
    local waited=$SECONDS conclusion
    until [ -n "$(newest_id "$1")" ]; do
        conclusion=$(ghr "$API/jobs?per_page=30" --paginate \
            --jq ".jobs[] | select(.name | endswith(\"$2\")) | .conclusion // empty") || conclusion=
        conclusion=${conclusion%%$'\n'*}
        case $conclusion in
            failure|cancelled|timed_out)
                say "the $2 job $conclusion: no $1 of this commit to test"
                exit 1 ;;
        esac
        sleep 15
    done
    say "$1 is there, $((SECONDS - waited)) s waited"
}

# fetch NAME DIR: the artifact by its id, resolved again on each try, since
# the download of a stale id fails with 404.
fetch() {
    local id try zip
    zip=$(mktemp)
    for try in 1 2 3 4 5 6; do
        id=$(newest_id "$1")
        if [ -n "$id" ] && gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/$id/zip" > "$zip" 2>/dev/null \
            && mkdir -p "$2" && unzip -q -o "$zip" -d "$2"; then
            rm -f "$zip"
            return 0
        fi
        say "$1 (artifact ${id:-none}) did not download, try $try of 6"
        sleep 10
    done
    rm -f "$zip"
    say "cannot download $1"
    return 1
}

mkdir -p "$DIR"
# The tree's myna snap, built by the job of that name while the shards boot.
wait_for myna-snap myna-snap
fetch myna-snap "$DIR/myna-snap"
echo "E2E_MYNA_SNAP=$(ls "$PWD"/"$DIR"/myna-snap/myna_*_amd64.snap)"
[ "${LATE_BACKENDS:-1}" = 1 ] || exit 0

wait_for backends-meta backends-build
fetch backends-meta "$DIR/meta"
BUILT=$(tr -d '\n' < "$DIR/meta/branch")
[ -n "$BUILT" ] || { say "none built: main's stand"; exit 0; }

fetch branch-backends "$DIR/branch-backends"
dir=$PWD/$DIR/branch-backends
for s in $BUILT; do
    snap=$(ls "$dir"/myna-"$s"_*.snap)
    case $s in
        piper) echo "E2E_PIPER_DIR=$dir" ;;
        translation)
            cp "$snap" "$E2E_ZH_DIR/myna-translation.snap"
            cp "$dir"/myna-translation+*.comp "$E2E_ZH_DIR/" ;;
        *)
            echo "E2E_${s^^}_SNAP=$snap"
            echo "E2E_${s^^}_COMP=$(echo "$dir"/myna-"$s"+*.comp)" ;;
    esac
done
