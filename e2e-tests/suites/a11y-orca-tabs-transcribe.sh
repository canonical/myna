#!/usr/bin/env bash
# snapshot: installed
# shard: 13
# the Transcribe page run of a11y-orca-tabs, on its own so the three run in different
# shards: see that suite.
set -uo pipefail
ORCA_TABS_RUNS=${ORCA_TABS_RUNS:-transcribe}
export ORCA_TABS_RUNS
# shellcheck source=e2e-tests/suites/a11y-orca-tabs.sh
source "$(dirname "$0")/a11y-orca-tabs.sh"
