#!/usr/bin/env bash
# snapshot: rig
# shard: 21
# requires: E2E_TEXT_SNAP
# What a real dictation types (steps 6 to 8 of past-dictations: curly quotes,
# a stutter, a long reading, a whole clip), on its own so the two halves run in
# different shards: see that suite.
set -uo pipefail
PAST_CASES=${PAST_CASES:-typing}
export PAST_CASES
# shellcheck source=e2e-tests/suites/past-dictations.sh
source "$(dirname "$0")/past-dictations.sh"
