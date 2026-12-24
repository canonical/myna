#!/usr/bin/env bash
# snapshot: bare
# desktops: kde
# shard: 30
# The never case of onboarding-faults (the link is dropped and stays down), on
# its own so the two cases run in different shards: see that suite.
set -uo pipefail
E2E_FAULT_CASES=${E2E_FAULT_CASES:-never}
export E2E_FAULT_CASES
SUITE_NAME=onboarding-faults-never
export SUITE_NAME
# shellcheck source=e2e-tests/suites/onboarding-faults.sh
source "$(dirname "$0")/onboarding-faults.sh"
