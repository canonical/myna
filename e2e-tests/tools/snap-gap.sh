#!/bin/bash
# Stands in for /usr/bin/snap (the onboarding-cancel suite moves the real one
# aside): the model's install waits GAP seconds first, so that the helper is
# between two snapd changes for as long as Cancel needs to be pressed there.
case "$*" in
    *install*myna-parakeet*) touch /run/e2e-gap; sleep "${GAP:-20}" ;;
esac
exec -a snap /usr/lib/snapd/snapd "$@"
