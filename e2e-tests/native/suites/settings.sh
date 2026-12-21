#!/usr/bin/env bash
# opt-in
# requires: E2E_NATIVE_SETTINGS
# HOOK: Myna Settings on the installed, snapd-free machine, in the
# NativeRuntime mode. It waits for config-native-runtime-adapter and
# config-native-runtime-selection (task snapless-e2e-lane, Handoff), which
# make Settings pick the native runtime when there is no snapd and show its
# surfaces (models from `myna-models`, providers from systemd, no snap
# install). Until then it is listed as not run, never as a pass; set
# E2E_NATIVE_SETTINGS=1 to run it, and it fails: nothing is driven yet.
#
# To fill it in: push the tree's myna-config (the lane's /usr/local/bin one is
# installed already), drive it with tools/shot.sh and shot-driver.py as the
# screens-* suites do (suites/screens-dictation.sh), starting from the pages
# the snap lanes cover: Dictation, Captions, Plugins (models), Diagnostics,
# onboarding. Assert the native runtime's own surfaces and that no page offers
# a snap install.
set -uo pipefail
echo "FAIL: the Settings suites for the native runtime are not written yet (task config-native-runtime-selection)"
exit 1
