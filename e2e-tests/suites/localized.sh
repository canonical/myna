#!/usr/bin/env bash
# snapshot: localized
# shard: 14
# Myna Settings reads a set-up machine as set up whatever the desktop
# language, though snap translates its own output there, and recommends the
# model for the desktop's language: FunASR, not yet installed, for Chinese.
# The tree's binary has no installed catalogs, so the Swedish one is built
# here and handed over through MYNA_CONFIG_LOCALEDIR (shot.sh --lang); Chinese
# has none there, which keeps the Chinese run's widget names English.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
L=sv_SE.UTF-8
P=localized-$REL

# Positive control: without translated snap output this suite proves nothing.
assert_on "snap prints translated headers" \
    "LANG=$L snap list | head -1 | grep -qv '^Name'"
catalogs=$(mktemp -d)
trap 'rm -rf "$catalogs"' EXIT
mkdir -p "$catalogs/locale/sv/LC_MESSAGES"
command -v msgfmt >/dev/null || sudo apt-get install -y -q gettext >/dev/null
msgfmt -o "$catalogs/locale/sv/LC_MESSAGES/myna-config.mo" "$REPO/client/myna-config/po/sv.po"
if ! { lxc file push -r "$catalogs/locale" "$VM/home/ubuntu/myna-shot/" \
    && lxc exec "$VM" -- chown -R 1000:1000 /home/ubuntu/myna-shot/locale \
    && lxc exec "$VM" -- chmod -R a+rX /home/ubuntu/myna-shot/locale; }; then
    echo "FAIL: the Swedish catalog was not pushed"
    FAILED=1
fi

if shot --lang "$L" waitfor:Diagnostik gone:Diagnostics shot:"$P"-settings.png; then
    echo "PASS: the settings window opened in Swedish"
else
    echo "FAIL: the settings window did not open in Swedish"; FAILED=1
fi
assert_on "onboarding found Myna and the model" \
    "grep 'onboarding assessment:' myna-shot/out/app.log | tail -1 | grep -q 'Client found, Model found'"

# FunASR's pill shows only on the Plugins page; the installed list's goes to Whisper.
if tree=$(shot --lang zh_CN.UTF-8 \
    waitfor:Diagnostics "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" \
    "click:speech model, choose another or open its settings" \
    "waitfor:A better model for 中文 is available" \
    "popclick:Manage Speech Models" waitfor:FunASR shot:"$P"-zh-dialog.png dump); then
    echo "PASS: Manage Speech Models hints a better model for 中文"
else
    echo "FAIL: no hint of a better model for 中文"; FAILED=1
fi
if grep -q "\[list item\] 'FunASR' (.*Best for 中文" <<<"$tree"; then
    echo "PASS: FunASR is best for 中文"
else
    echo "FAIL: FunASR is not marked best for 中文"; FAILED=1
fi
suite_status
