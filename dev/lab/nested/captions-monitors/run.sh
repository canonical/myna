#!/usr/bin/env bash
# The GNOME captions overlay on two monitors, in a nested headless Shell: a
# box dragged to the second monitor stays there after the extension restarts
# and after the whole Shell restarts. Run on the lab host (chug), where
# gnome-shell is installed, from anywhere in the checkout:
#
#     dev/lab/nested/captions-monitors/run.sh [OUT_DIR]
#
# Prints PASS or FAIL per check, leaves screenshots and logs in OUT_DIR
# (default ~/.cache/agent-tmp/myna/captions-monitors) and exits non-zero on a
# failure. The Shell runs only through dev/nested-session.sh.
set -u
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../../../.." && pwd)
out=${1:-$HOME/.cache/agent-tmp/myna/captions-monitors}
mkdir -p "$out"
cfg=$(mktemp -d "$out/cfg.XXXXXX")
export XDG_CONFIG_HOME=$cfg/config XDG_DATA_HOME=$cfg/data XDG_CACHE_HOME=$cfg/cache
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME"
export MYNA_EXT=$root/extensions/myna-shell MYNA_RIG=$here
timeout 300 "$root/dev/nested-session.sh" bash "$here/inner.sh" "$out"
rc=$?
rm -rf "$cfg"
exit $rc
