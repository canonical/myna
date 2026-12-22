#!/usr/bin/env bash
# The branch's own backend builds, for run-suite.sh (E2E_LATE_INPUTS) to take
# just before the first suite that installs backends: the shards start while
# snaps.yml still builds them, and the suites that need no backend run in the
# meantime. Waits for this run's `backends-build` job (e2e.yml), which leaves
# the artifact `backends-meta` (what it built) and, for a branch that built
# any, `branch-backends`; prints the E2E_* variables that name them, one
# NAME=VALUE a line on stdout (the progress goes to stderr).
#
# Reads GH_TOKEN, GITHUB_REPOSITORY, GITHUB_RUN_ID and E2E_ZH_DIR (where the
# translation snap goes); LATE_DIR (default ci-late) is where it downloads.
set -euo pipefail

DIR=${LATE_DIR:-ci-late}
API=repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID
say() { echo "ci-late: $*" >&2; }

# The meta artifact exists once the job succeeded; a job that ended any other
# way will never leave one.
waited=$SECONDS
have_meta() {
    local names
    names=$(gh api "$API/artifacts" --paginate --jq '.artifacts[].name')
    grep -qx backends-meta <<< "$names"
}
until have_meta; do
    conclusion=$(gh api "$API/jobs" --paginate \
        --jq '[.jobs[] | select(.name | endswith("backends-build"))][0].conclusion // ""')
    case $conclusion in
        failure|cancelled|timed_out)
            say "the backends-build job $conclusion: no backend of this commit to test"
            exit 1 ;;
    esac
    sleep 15
done
say "the branch's backends are built, $((SECONDS - waited)) s waited"

mkdir -p "$DIR"
gh run download "$GITHUB_RUN_ID" -R "$GITHUB_REPOSITORY" -n backends-meta -D "$DIR/meta" >&2
BUILT=$(tr -d '\n' < "$DIR/meta/branch")
[ -n "$BUILT" ] || { say "none built: main's stand"; exit 0; }

gh run download "$GITHUB_RUN_ID" -R "$GITHUB_REPOSITORY" -n branch-backends -D "$DIR/branch-backends" >&2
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
