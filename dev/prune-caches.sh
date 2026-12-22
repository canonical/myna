#!/bin/bash
# Delete GitHub Actions caches that a newer copy of the same cache supersedes.
#
#   dev/prune-caches.sh <owner/repo> [--dry-run]
#
# canonical/launch-workshop saves its cache under <key>-<run id>-<attempt> on
# every run and restores by prefix, so each run adds ~350 MB; past the 10 GB
# quota GitHub evicts least recently used first, the spread image included.
# This keeps the newest entry per key family and ref (a key without its
# trailing input hash or revision: snapcraft-base-X64-19676, myna-snap-<version>-<hash>),
# drops a branch's copy of a key main also holds (the branch reads main's),
# and drops every cache of a branch that is gone or a pull request that is
# closed: nothing reads those again. The workshop part can go once canonical/launch-workshop#362 lands
# and we adopt its cache-key input.
set -euo pipefail

repo=$1
dry_run=${2:-}

caches=$(gh cache list -R "$repo" --limit 1000 --json id,key,ref,lastAccessedAt,sizeInBytes)
branches=$(gh api --paginate "repos/$repo/branches?per_page=100" --jq '.[].name' | sed 's|^|refs/heads/|')
pulls=$(gh pr list -R "$repo" --state open --limit 1000 --json number --jq '.[].number' | sed 's|.*|refs/pull/&/merge|')
live=$(printf '%s\n%s\n' "$branches" "$pulls" | jq -R . | jq -sc 'map(select(. != ""))')

jq -r --argjson live "$live" '
    (map(select(.ref == "refs/heads/main").key)) as $main
    | def family: sub("-[0-9]+-[0-9]+$"; "") | sub("-[0-9a-f]{64}$"; "")
        | sub("^(?<p>snapcraft-base-[A-Za-z0-9]+)-[0-9]+$"; "\(.p)")
        | sub("^(?<p>myna-snap)-[0-9][^-]*$"; "\(.p)");
    (map(select(.ref as $r | $live | index($r) | not))[]
        | "\(.id) \(.sizeInBytes / 1048576 | floor) MB \(.ref) \(.key) (ref gone)"),
    (map(select(.ref != "refs/heads/main" and (.key as $k | $main | index($k))))[]
        | "\(.id) \(.sizeInBytes / 1048576 | floor) MB \(.ref) \(.key) (main has it)"),
    (map(select(.ref as $r | $live | index($r)))
        | map(select(.ref == "refs/heads/main" or (.key as $k | $main | index($k) | not)))
        | map(.group = "\(.key | family)@\(.ref)")
        | group_by(.group)[]
        | sort_by(.lastAccessedAt) | reverse | .[1:][]
        | "\(.id) \(.sizeInBytes / 1048576 | floor) MB \(.ref) \(.key)")' <<<"$caches" |
    while read -r id rest; do
        echo "delete $id $rest"
        [[ $dry_run == --dry-run ]] || gh cache delete "$id" -R "$repo"
    done
