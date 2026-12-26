#!/usr/bin/env bash
# Myna Settings as the myna-config deb ships it, in NativeRuntime against the
# packaged stack on a machine with no snapd: settings.sh with Parakeet (the
# model the debs lane installs) as the real speech provider and the installed
# /usr/bin/myna-config as the program. model choice, the daemon following it,
# Diagnostics, Model Settings and "never reached for snapd" are its steps.
exec env SETTINGS_FAMILY=parakeet SETTINGS_LABEL=Parakeet bash "$(dirname "$0")/settings.sh"
