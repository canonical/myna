#!/usr/bin/env bash
# snapshot: dictation
# shard: 4
# Every Settings page audited through AT-SPI, with the keyboard: each
# interactive widget has a name that is not an icon name and can take focus,
# Tab (from the window's start) reaches every one of them and comes back to
# where it began, and each stop shows a focus indicator (the pixels around
# it differ from the next stop's). The driver's `a11y:<page>` step lists
# every finding of every page and fails the run after the last step.
# Runs on Xvfb on every desktop: the widgets are the toolkit's, not the
# compositor's. What it cannot see: state shown by colour alone, which the
# source audit in .kb/accessibility.md covers.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

step() { echo "-- $1. $2"; }
# page NAME STEP...: Settings opens, goes to the page, and the page is audited.
page() {
    local name=$1
    shift
    shot --polkit allow waitfor:Diagnostics "waitfor:Add Setup" "$@" "a11y:$name" unnamed \
        || { echo "the $name page has accessibility findings" >&2; FAILED=1; }
}

step 1 "the tabs"
page Dictation settle:1
page Captions "tab:Captions" "waitfor:Appearance"
page Transcribe "tab:Transcribe" "waitfor:Setups"
page Diagnostics "tab:Diagnostics" "waitfor:Refresh diagnostics"

step 2 "the pages the Dictation tab opens"
page Plugins "click:Plugins@list item" "waitfor:Speech Models"
page "Past Dictations" "click:Past Dictations" "waitfor:Keep a Record"

step 3 "the menus"
page "Main Menu" "click:Main Menu" "waitfor:About"
page "Add Setup menu" "click:Add Setup" "waitfor:Start from scratch"

step 4 "a setup and its Add Step page"
page "Setup editor" "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup"
page "Add Step" "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" \
    "click:Add Step" "waitfor:Install Numbers as digits"

step 5 "Settings printed no critical or warning"
assert_on "app.log has no GTK or GLib critical or warning" \
    '. myna-shot/dictation-lib.sh; app_log_clean myna-shot/out/app.log'
suite_status
