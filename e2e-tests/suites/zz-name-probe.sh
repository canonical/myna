#!/usr/bin/env bash
# snapshot: rig
# shard: 2
# requires: E2E_MYNA_DEB
set -uo pipefail
source "$(dirname "$0")/lib.sh"
REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
PROXY=$(apt_proxy)
on "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb" >/dev/null
on 'mkdir -p myna-shot/out'
shot waitfor:Diagnostics "tab:Transcribe" "click:Edit Setups" \
    "click:Add Setup" "popclick:Start from scratch@$BTN" "waitfor:Delete Setup" whofocus wait:2 whofocus \
    "click:Name@text" whofocus "key:ctrl+a" whofocus "type:I" whofocus wait:1 whofocus "type:n" whofocus "type:t" whofocus wait:2 whofocus dump
suite_status
