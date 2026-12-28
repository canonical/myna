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
# closed: nothing reads those again, and any cache of an auto/land-* or ac/*
# branch not read for a day. Last, while what is left is over a budget under
# the quota (8 GiB of 10), the least recently read caches of branches go: each
# landing is a new ref that saves its own copies and would otherwise evict the
# ones main's warm-caches job keeps for everybody, main's are never dropped for
# size. The workshop part can go once canonical/launch-workshop#362 lands and
# we adopt its cache-key input.
set -euo pipefail

repo=$1
dry_run=${2:-}
# Bytes of caches to leave, under the 10 GiB quota.
budget=${PRUNE_BUDGET_BYTES:-8589934592}

caches=$(gh cache list -R "$repo" --limit 1000 --json id,key,ref,lastAccessedAt,sizeInBytes)
branches=$(gh api --paginate "repos/$repo/branches?per_page=100" --jq '.[].name' | sed 's|^|refs/heads/|')
pulls=$(gh pr list -R "$repo" --state open --limit 1000 --json number --jq '.[].number' | sed 's|.*|refs/pull/&/merge|')
live=$(printf '%s\n%s\n' "$branches" "$pulls" | jq -R . | jq -sc 'map(select(. != ""))')

jq -r --argjson live "$live" --argjson budget "$budget" '
    def mb: .sizeInBytes / 1048576 | floor;
    def family: sub("-[0-9]+-[0-9]+$"; "") | sub("-[0-9a-f]{64}$"; "")
        | sub("^(?<p>snapcraft-base-[A-Za-z0-9]+)-[0-9]+$"; "\(.p)")
        | sub("^(?<p>myna-snap)-[0-9][^-]*$"; "\(.p)");
    (map(select(.ref == "refs/heads/main").key)) as $main
    | ((map(select(.ref as $r | $live | index($r) | not) | .reason = "ref gone")
       + map(select(.ref != "refs/heads/main" and (.key as $k | $main | index($k))) | .reason = "main has it")
       + map(select((.ref | test("^refs/heads/(auto/land-|ac/)"))
            and ((.lastAccessedAt | sub("\\.[0-9]+"; "") | fromdateiso8601) < (now - 86400)))
            | .reason = "unread for a day")
       + [map(select(.ref as $r | $live | index($r)))
          | map(select(.ref == "refs/heads/main" or (.key as $k | $main | index($k) | not)))
          | map(.group = "\(.key | family)@\(.ref)")
          | group_by(.group)[]
          | sort_by(.lastAccessedAt) | reverse | .[1:][]
          | .reason = "superseded"])
      | unique_by(.id)) as $gone
    | ($gone | map(.id)) as $ids
    | (map(select(.id as $i | $ids | any(. == $i) | not))) as $kept
    | ($kept | map(.sizeInBytes) | add // 0) as $total
    | ($kept | map(select(.ref != "refs/heads/main")) | sort_by(.lastAccessedAt)) as $branch
    | (reduce $branch[] as $c ({over: ($total - $budget), drop: []};
          if .over > 0 then .over -= $c.sizeInBytes | .drop += [$c | .reason = "over the budget"] else . end)
       | .drop) as $trim
    | ($gone + $trim)[] | "\(.id) \(mb) MB \(.ref) \(.key) (\(.reason))"' <<<"$caches" |
    while read -r id rest; do
        echo "delete $id $rest"
        [[ $dry_run == --dry-run ]] || gh cache delete "$id" -R "$repo"
    done
