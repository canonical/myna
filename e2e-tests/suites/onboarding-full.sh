#!/usr/bin/env bash
# snapshot: bare
# shard: 3
# The whole first-run onboarding on a bare machine: Welcome -> Install all
# components (snapd flag, Dictation app, model; polkit allowed) -> How to
# dictate -> Done opens the Settings window. Afterwards the machine must be
# exactly what onboarding promises: flag on, snaps installed, backend
# connected, daemon active, shortcut set. On Xfce and Plasma the myna-config deb has
# just been installed, so the indicator's host is not running yet: the run
# starts it (issue #79). Settings installs from its flavour's channel
# (E2E_SNAP_FLAVOUR); where this commit published there (CI on main and tags,
# E2E_CHANNEL_IS_COMMIT) onboarding ends on the same build of Settings and
# myna, so no version banner. Elsewhere that myna is main's, and so it is
# where a later push published over this commit before the suite ran: the
# tree's (E2E_MYNA_SNAP) goes over it, as run-suite.sh does on every other
# snapshot, and then the banner must be gone.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

P=onboarding-$REL
S=shots/onboarding-full

install_hud_host_entry

SKEW_DEFAULT=$VERSION_SKEW
VERSION_SKEW=expected
shot --polkit allow --monitor "$P" \
    "waitfor:Next@$BTN" shot:$S/01-welcome.png \
    "click:Next@$BTN" "waitfor:Install all components" shot:$S/02-components.png \
    "click:Install all components" "gone:Install all components" shot:$S/03-installing.png \
    "burst:$P-install:5:900:How to dictate" \
    "waitfor:Done@$BTN" shot:$S/04-how-to-dictate.png \
    "click:Done@$BTN" "waitfor:Diagnostics" shot:$S/05-settings.png
ran=$?
# Where an install's time went, task by task: a download, a snapd refresh.
# shellcheck disable=SC2016 # expands in the VM
on 'for id in $(snap changes | awk "/Install/ {print \$1}"); do
    echo "== change $id"; snap tasks "$id"
done > myna-shot/out/install-tasks.txt 2>&1
# A seeded blob snapd installed from is linked into place: 3+ links, not 2.
echo "== seeded blobs (links, size, sha3)" >> myna-shot/out/install-tasks.txt
stat -c "%h %s %n" /var/cache/e2e-blobs/* >> myna-shot/out/install-tasks.txt 2>&1' || true
[ "$ran" = 0 ] || { echo "onboarding run failed" >&2; exit 1; }

assert_on "user-daemons flag on" \
    'sudo snap get system experimental.user-daemons | grep -q true'
assert_on "myna snap installed" \
    'snap list myna >/dev/null'
assert_on "myna-parakeet installed" \
    'snap list myna-parakeet >/dev/null'
assert_on "myna:backend connected to a provider" \
    'snap connections myna | grep -E "myna:backend[[:space:]]+myna-[a-z]+:provider" | grep -q .'
assert_on "dictation daemon active" \
    'systemctl --user is-active -q snap.myna.myna.service'
assert_shortcut_bound
assert_input_method_up
assert_hud_host_up

# The channel is not this commit's once a later push published over it.
OWN=''
if [ -n "${E2E_CHANNEL_IS_COMMIT:-}" ]; then
    got=$(on "snap list myna | awk 'NR==2 {print \$2}'" | tr -d '\r')
    want=$(basename "${E2E_MYNA_SNAP:-}" | sed -n 's/^myna_\(.*\)_[a-z0-9]*\.snap$/\1/p')
    if [ -z "$want" ] || [ "$got" = "$want" ]; then
        OWN=1
    else
        echo "NOTE: the channel's myna is $got, not this build's $want: a later push published"
    fi
fi
VERSION_SKEW=$SKEW_DEFAULT
if [ -n "$OWN" ]; then
    if shot "waitfor:Diagnostics" noskew:5 shot:$S/06-channel-build.png; then
        echo "PASS: no version banner on the channel's myna (06-channel-build)"
    else
        echo "FAIL: the version banner on the channel's myna"; FAILED=1
    fi
elif [ -n "${E2E_MYNA_SNAP:-}" ]; then
    echo "-- the channel's myna is not this build's: the tree's goes over it"
    install_myna_snap "$VM" "$E2E_MYNA_SNAP"
    shot "waitfor:Diagnostics" noskew:5 shot:$S/06-this-build.png \
        || { echo "FAIL: the version banner with this build's myna"; FAILED=1; }
else
    echo "NOTE: neither E2E_CHANNEL_IS_COMMIT nor E2E_MYNA_SNAP: the version banner is not checked"
fi
suite_status
