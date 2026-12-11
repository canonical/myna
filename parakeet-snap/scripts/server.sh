#!/bin/bash
#
# Start the parakeet server, installing the int8 model component on first run.
#
# The weights ship as a snap component, not in the base snap, so a fresh
# install has no model at all. The install hook only selects the engine
# (`modelctl use-engine ... --no-install-components`): a component install
# started from a hook joins the install/seed change, which must not happen
# during image seeding. The first server start is the trigger instead, and
# this daemon runs as root inside the snap, so it can install its own
# component with snapctl.
#
# While the download runs, `model-status` beside provider.env says so. The
# desktop reads that file to tell "downloading the speech model on first run"
# from "the model is not running", and shows a notice instead of an error.
#
# Nothing here may crash-loop: an offline first boot has to recover by itself
# once the network comes up, so a failed attempt leaves the daemon running
# with STATE=error and retries with backoff.

set -euo pipefail

readonly COMPONENT="model-parakeet-int8"
# The store download is compressed; the installed model is 812 MB
# (models/parakeet-tdt-0.6b-v3/model.yaml disk-size). snapd exposes no
# percentage to snapctl, so this is an estimate for the notice, not a counter.
readonly DOWNLOAD_SIZE="~700 MB"
readonly SHARE="$SNAP_COMMON/share/provider"
readonly STATUS="$SHARE/model-status"
# A test or support knob: an offline first boot retries for as long as it
# takes, doubling the wait up to the cap.
readonly RETRY_SECONDS="${MYNA_MODEL_INSTALL_RETRY_SECONDS:-10}"
readonly RETRY_MAX_SECONDS=300
# How long snapd's mount of the freshly installed component may take to show
# up in this mount namespace before the attempt is treated as failed.
readonly VISIBLE_SECONDS=60

# Replace a status file whole: a consumer never reads half a state.
write_status() {
    local state="$1"
    local message="${2:-}"
    local tmp="$STATUS.tmp"
    {
        printf 'STATE=%s\n' "$state"
        printf 'COMPONENT=%s\n' "$COMPONENT"
        printf 'SIZE=%s\n' "$DOWNLOAD_SIZE"
        if [ -n "$message" ]; then
            printf 'MESSAGE=%s\n' "$message"
        fi
    } >"$tmp"
    chmod 0644 "$tmp"
    mv -f "$tmp" "$STATUS"
}

# Consumers identify a provider by provider.env. myna-server writes it when it
# starts serving, but the download notice must be attributable before that,
# so write the same identity here; myna-server replaces it atomically later.
write_provider_env() {
    local socket_path socket_name tmp
    socket_path="$(modelctl get ws.unix-socket 2>/dev/null || true)"
    socket_name="${socket_path##*/}"
    # The install hook sets this; a snap whose cache is not there yet still
    # has the same socket, and myna-server corrects the file when it starts.
    [ -n "$socket_name" ] || socket_name="myna.sock"
    tmp="$SHARE/provider.env.tmp"
    {
        printf 'SNAP_NAME=%s\n' "$SNAP_NAME"
        printf 'SNAP_INSTANCE_NAME=%s\n' "$SNAP_INSTANCE_NAME"
        printf 'UNIX_SOCKET=%s\n' "$socket_name"
    } >"$tmp"
    chmod 0644 "$tmp"
    mv -f "$tmp" "$SHARE/provider.env"
}

# Install the component and wait for it to be usable, retrying until it is.
install_model() {
    local attempt=0 delay="$RETRY_SECONDS" waited
    while [ ! -e "$SNAP_COMPONENTS/$COMPONENT" ]; do
        attempt=$((attempt + 1))
        # snapd owns the download: snapctl blocks until the change finishes
        # and reports no percentage, so the state is indeterminate on purpose.
        write_status downloading
        if snapctl install "+$COMPONENT"; then
            waited=0
            while [ ! -e "$SNAP_COMPONENTS/$COMPONENT" ] && [ "$waited" -lt "$VISIBLE_SECONDS" ]; do
                sleep 1
                waited=$((waited + 1))
            done
            if [ -e "$SNAP_COMPONENTS/$COMPONENT" ]; then
                break
            fi
            write_status error "the speech model installed but is not visible yet"
            echo "server: $COMPONENT installed but not visible under $SNAP_COMPONENTS" >&2
        else
            write_status error "the speech model download failed; retrying"
            echo "server: installing $COMPONENT failed (attempt $attempt); retrying in ${delay}s" >&2
        fi
        sleep "$delay"
        delay=$((delay * 2))
        if [ "$delay" -gt "$RETRY_MAX_SECONDS" ]; then
            delay="$RETRY_MAX_SECONDS"
        fi
    done
}

mkdir -p "$SHARE"

if [ ! -e "$SNAP_COMPONENTS/$COMPONENT" ]; then
    write_provider_env
    install_model
fi
write_status ready

# `status` reads the active engine from modelctl's cache; `engine` and
# `show-engine` re-score the hardware, which fails without hardware-observe -
# the state every sideload starts in.
engine="$(modelctl status --format=json | jq -r .engine)"
exec modelctl run -- "$SNAP/engines/$engine/server"
