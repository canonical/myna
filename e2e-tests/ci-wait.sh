#!/usr/bin/env bash
# Wait for e2e.yml's `late` job, which uploads the artifact `late-ready` once
# the builds the shard needs (deb, myna snap, backends, config binary) are
# done: about 90 shards start with the run, so this must not spend the REST
# limit (run 51191953802 ran out of it polling the jobs list).
#
# One request every 20 s (and up to 7 s of jitter) for the artifact by name,
# sent with If-None-Match: the answer to an unchanged list is a 304, which the
# limit does not count, so a shard costs about two requests. A rate-limit
# answer waits for X-RateLimit-Reset (or Retry-After) and is not retried in a
# loop. Gives up after LATE_WAIT_MAX seconds (default 2400).
#
# Reads GITHUB_TOKEN, GITHUB_REPOSITORY, GITHUB_RUN_ID. LATE_ARTIFACT names
# another marker than `late-ready` (native.yml's `native-ready`). LATE_API_URL
# overrides https://api.github.com and LATE_POLL the 20 s, for the test.
set -uo pipefail

api=${LATE_API_URL:-https://api.github.com}
url="$api/repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/artifacts?name=${LATE_ARTIFACT:-late-ready}&per_page=1"
poll=${LATE_POLL:-20}
max=${LATE_WAIT_MAX:-2400}
etag='' requests=0 unchanged=0 errors=0
hdr=$(mktemp) body=$(mktemp)
trap 'rm -f "$hdr" "$body"' EXIT

while :; do
    args=(-sS -o "$body" -D "$hdr" -w '%{http_code}' -H "Authorization: Bearer $GITHUB_TOKEN" \
        -H 'Accept: application/vnd.github+json')
    [ -z "$etag" ] || args+=(-H "If-None-Match: $etag")
    code=$(curl "${args[@]}" "$url") || code=000
    requests=$((requests + 1))
    case $code in
        200)
            errors=0
            etag=$(sed -n 's/^[Ee][Tt]ag: *//p' "$hdr" | tr -d '\r' | head -1)
            if [ "$(jq -r '[.artifacts[] | select(.expired == false)] | length' "$body" 2>/dev/null || echo 0)" -gt 0 ]; then
                echo "ci-wait: ${LATE_ARTIFACT:-late-ready} after $SECONDS s, $requests requests ($unchanged unchanged)"
                exit 0
            fi ;;
        304) errors=0 unchanged=$((unchanged + 1)) ;;
        403|429)
            reset=$(sed -n 's/^[Xx]-[Rr]ate[Ll]imit-[Rr]eset: *//p' "$hdr" | tr -d '\r' | head -1)
            retry=$(sed -n 's/^[Rr]etry-[Aa]fter: *//p' "$hdr" | tr -d '\r' | head -1)
            if [ -n "$retry" ]; then wait=$retry
            elif [ -n "$reset" ]; then wait=$((reset - $(date +%s) + 1))
            else wait=60; fi
            [ "$wait" -gt 0 ] || wait=1
            echo "ci-wait: rate limited ($code), waiting ${wait}s for the reset"
            sleep "$wait"
            continue ;;
        *)
            errors=$((errors + 1))
            echo "ci-wait: the API answered $code ($errors in a row)" >&2
            if [ "$errors" -ge 20 ]; then echo "ci-wait: the API has failed for 20 requests; giving up" >&2; exit 1; fi ;;
    esac
    if [ "$SECONDS" -ge "$max" ]; then
        echo "ci-wait: no ${LATE_ARTIFACT:-late-ready} after $max s, $requests requests: the builds did not finish" >&2
        exit 1
    fi
    sleep $((poll + RANDOM % (poll / 3 + 1)))
done
