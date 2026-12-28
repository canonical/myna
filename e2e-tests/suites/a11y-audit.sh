#!/usr/bin/env bash
# snapshot: dictation
# shard: 27
# opt-in
# requires: E2E_A11Y
# Every Settings page audited through AT-SPI, with the keyboard: each
# interactive widget has a name that is not an icon name and can take focus,
# Tab (from the window's start) reaches every one of them and comes back to
# where it began, and each stop shows a focus indicator (the pixels around
# it differ from the next stop's). The driver's `a11y:<page>` step lists
# every finding of every page and fails the run after the last step.
# Opt-in: E2E_A11Y=1, which e2e.yml sets for the nightly and for a dispatch
# naming this suite, so a Ready run does not pay its 3 to 6 minutes a desktop.
# Runs on Xvfb on every desktop: the widgets are the toolkit's, not the
# compositor's. What it cannot see: state shown by colour alone, which the
# one case there is has the invalid state too (e2e-tests/AGENTS.md).
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

step() { echo "-- $1. $2"; }
# page NAME STEP...: Settings opens and goes to the page, which the STEPs
# audit (a11y:NAME), and no interactive widget on it is unnamed.
page() {
    local name=$1
    shift
    shot --polkit allow waitfor:Diagnostics "waitfor:Add Setup" "$@" unnamed \
        || { echo "FAIL: the $name page has accessibility findings"; FAILED=1; }
}

step 1 "the tabs"
page Dictation settle:1 "a11y:Dictation"
page Captions "tab:Captions" "waitfor:Appearance" "a11y:Captions"
page Transcribe "tab:Transcribe" "waitfor:Setups" "a11y:Transcribe"
page Diagnostics "tab:Diagnostics" "waitfor:Refresh diagnostics" "a11y:Diagnostics"

step 2 "the pages the Dictation tab opens"
page Plugins "click:Plugins@list item" "waitfor:Speech Models" "a11y:Plugins"
page "Past Dictations" "click:Past Dictations" "waitfor:Keep a Record" "a11y:Past Dictations"

step 3 "the menus"
# The menu's items have no AT-SPI name in any GTK 4.24 app (a bare Gtk.Application
# with a Gio.Menu answers the same), so `unnamed` is not asked of this popover:
# the upstream finding is in the plan's harden-a11y-settings task.
shot --polkit allow waitfor:Diagnostics "waitfor:Add Setup" mark "click:Main Menu" wait:1 "a11y:Main Menu:new" \
    || { echo "FAIL: the Main Menu has accessibility findings"; FAILED=1; }
page "Add Setup menu" mark "click:Add Setup" "waitfor:Start from scratch" "a11y:Add Setup menu:new"

step 4 "a setup and its Add Step page"
page "Setup editor" "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" "a11y:Setup editor"
page "Add Step" "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" \
    "click:Add Step" "waitfor:Install Numbers as digits" "a11y:Add Step"

step 5 "Settings printed no critical or warning"
assert_on "app.log has no GTK or GLib critical or warning" \
    '. myna-shot/dictation-lib.sh; app_log_clean myna-shot/out/app.log'
suite_status
