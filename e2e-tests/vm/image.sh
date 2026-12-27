#!/usr/bin/env bash
# Publish and fetch the provisioned desktop VMs as OCI artifacts on GHCR, so a
# job imports them instead of installing a desktop for 11-16 minutes.
#
# An artifact is the VM `lxc export`ed with its snapshots up to `rig` (the
# stages that need nothing from the tree under test, see provision.sh) in the
# pool's own format, plus the snapd cache provisioning saved. It lives at
# ghcr.io/<owner>/myna-e2e-<desktop>-<release>:<hash>, <hash> being the
# content of the files that decide what provisioning builds, so a change to
# them misses the image and falls back to provisioning.
#
# Usage: image.sh ref|exists|push|pull --release noble|resolute|stonking [--desktop gnome|xubuntu|kde]
#   ref     print the artifact's reference
#   exists  exit 0 when the registry holds it, 1 when not
#   push    publish the provisioned VM (a GITHUB_TOKEN with packages: write)
#   pull    import it: exit 1 when there is none, nothing is changed then;
#           an attempt that outlasts PULL_TIMEOUT_S (480, a pull takes 2.5-4.8
#           minutes) is killed and tried again, PULL_ATTEMPTS (2) times
# E2E_POOL, the pool the VM is imported into, must use the exporter's driver
# (btrfs in CI): the export is the driver's own stream.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=e2e-tests/vm/lib.sh
source "$HERE/lib.sh"

ORAS_VERSION=1.4.0
ORAS_SHA256=d8e1dce2fd8ce996f1d901845b688eb0cf505a6082897606f053825bb47935d1
MEDIA_VM=application/vnd.myna.e2e.vm.v1.tar+zstd
MEDIA_CACHE=application/vnd.myna.e2e.snapd-cache.v1.tar

CMD=${1:-} ; shift || true
RELEASE=''
while [ $# -gt 0 ]; do
    case $1 in
        --release) RELEASE=$2; shift 2 ;;
        --desktop) E2E_DESKTOP=$2; shift 2 ;;
        -h|--help) sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
done
check_release "$RELEASE"
check_desktop
VM=$(vm_name "$RELEASE")

image_hash() {
    local f
    for f in lib.sh provision.sh user-data.common "user-data.$E2E_DESKTOP"; do
        cat "$HERE/$f"
    done | sha256sum | cut -c1-16
}

OWNER=$(printf %s "${GITHUB_REPOSITORY_OWNER:-canonical}" | tr '[:upper:]' '[:lower:]')
REF=ghcr.io/$OWNER/myna-e2e-$E2E_DESKTOP-$RELEASE:$(image_hash)

ORAS=$(command -v oras || true)
ensure_oras() {
    [ -z "$ORAS" ] || return 0
    mkdir -p "$RUN_DIR/bin"
    ORAS=$RUN_DIR/bin/oras
    [ -x "$ORAS" ] || {
        local tgz=$RUN_DIR/bin/oras.tgz
        curl -fsSL -o "$tgz" "https://github.com/oras-project/oras/releases/download/v$ORAS_VERSION/oras_${ORAS_VERSION}_linux_amd64.tar.gz"
        echo "$ORAS_SHA256  $tgz" | sha256sum -c - >/dev/null
        tar -C "$RUN_DIR/bin" -xzf "$tgz" oras
        rm "$tgz"
    }
    # GITHUB_TOKEN reads the repository's packages and, with packages: write, publishes them.
    if [ -n "${GITHUB_TOKEN:-}" ]; then
        printf %s "$GITHUB_TOKEN" | "$ORAS" login ghcr.io -u "${GITHUB_ACTOR:-github-actions}" --password-stdin >/dev/null
    fi
}

case $CMD in
    ref) echo "$REF" ;;
    exists)
        ensure_oras
        "$ORAS" manifest fetch "$REF" >/dev/null 2>&1
        ;;
    push)
        ensure_oras
        snapshots "$VM" | grep -qx rig || { echo "$VM has no rig snapshot: provision it first" >&2; exit 1; }
        lxc stop --force "$VM" 2>/dev/null || true
        tmp=$(mktemp -d "$RUN_DIR/image.XXXXXX")
        trap 'rm -rf "$tmp"' EXIT
        # Only the stages the artifact promises: a later one (dictation) is the tree's.
        for s in $(snapshots "$VM" | grep -vxE 'bare|components-only|installed|localized|rig|translation'); do
            lxc delete "$VM/$s"
        done
        lxc export "$VM" "$tmp/vm.tar.zst" --optimized-storage --compression zstd
        tar -C "$SNAPD_CACHE" -cf "$tmp/snapd-cache.tar" .
        ls -lh "$tmp"
        # GHCR can answer a blob's final PUT with 400; a retry skips the blobs it has.
        for attempt in 1 2 3; do
            (cd "$tmp" && "$ORAS" push "$REF" \
                --annotation "org.opencontainers.image.source=https://github.com/${GITHUB_REPOSITORY:-canonical/myna}" \
                --annotation "org.opencontainers.image.description=Provisioned $E2E_DESKTOP $RELEASE VM for the Myna e2e suites" \
                "vm.tar.zst:$MEDIA_VM" "snapd-cache.tar:$MEDIA_CACHE") && break
            [ "$attempt" -lt 3 ] || exit 1
            echo "== push attempt $attempt failed, retrying" >&2
            sleep 30
        done
        echo "== pushed $REF"
        ;;
    pull)
        for attempt in $(seq "${PULL_ATTEMPTS:-2}"); do
            rc=0
            timeout -k 10 "${PULL_TIMEOUT_S:-480}" "$0" pull-once --release "$RELEASE" --desktop "$E2E_DESKTOP" || rc=$?
            [ "$rc" != 0 ] || exit 0
            if lxc info "$VM" >/dev/null 2>&1; then lxc delete --force "$VM" >/dev/null 2>&1 || true; fi
            # An import killed part way leaves the volume it was restoring,
            # which the next attempt refuses ("Cannot restore volume, already
            # exists on target"): run 52061779193 fell back to provisioning
            # for 15 minutes over it.
            lxc storage volume delete "${E2E_POOL:-$(lxc profile device get default root pool 2>/dev/null || echo default)}" \
                "virtual-machine/$VM" >/dev/null 2>&1 || true
            [ "$rc" != 4 ] || exit 1
            echo "== pull attempt $attempt failed (exit $rc)" >&2
        done
        exit 1
        ;;
    pull-once)
        ensure_oras
        if lxc info "$VM" >/dev/null 2>&1; then
            echo "== $VM exists: not importing $REF"
            exit 0
        fi
        tmp=$(mktemp -d "$RUN_DIR/image.XXXXXX")
        trap 'rm -rf "$tmp"' EXIT
        manifest=$("$ORAS" manifest fetch "$REF") || { echo "== no image $REF" >&2; exit 4; }
        vm_digest=$(jq -r --arg t "$MEDIA_VM" '.layers[] | select(.mediaType == $t) | .digest' <<< "$manifest")
        cache_digest=$(jq -r --arg t "$MEDIA_CACHE" '.layers[] | select(.mediaType == $t) | .digest' <<< "$manifest")
        if [ -z "$vm_digest" ] || [ -z "$cache_digest" ]; then echo "== $REF lacks a layer" >&2; exit 1; fi
        # The VM streams into the import as it arrives (downloading it to
        # disk first, then importing, took the sum of the two), and the
        # snapd cache comes beside it.
        "$ORAS" blob fetch --output "$tmp/snapd-cache.tar" "${REF%:*}@$cache_digest" >/dev/null &
        cache_pid=$!
        "$ORAS" blob fetch --output - "${REF%:*}@$vm_digest" | lxc import - ${E2E_POOL:+-s "$E2E_POOL"}
        wait "$cache_pid"
        mkdir -p "$SNAPD_CACHE"
        tar -C "$SNAPD_CACHE" -xf "$tmp/snapd-cache.tar"
        snapshots "$VM" | grep -qx rig || { echo "$REF has no rig snapshot" >&2; lxc delete --force "$VM"; exit 1; }
        echo "== imported $REF"
        ;;
    *) echo "usage: image.sh ref|exists|push|pull --release R [--desktop D]" >&2; exit 2 ;;
esac
