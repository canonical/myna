#!/usr/bin/env bash
# Flatpak spike VMs on the lab host: a copy-on-write copy of an e2e VM's `bare`
# snapshot with flatpak and the runtime installed once (`prep`), then a throwaway
# copy of that per probe run (`run`), and `drop` to delete it all. Every VM is on
# the zfs pool of its source (vms). Run on the lab host, from a synced checkout:
#   flatpak-vm.sh prep|run|drop DESKTOP RELEASE [PROBE [FILE...]]
# `run` pushes PROBE and FILE... from ~/myna-lab/run/flatpak/push/ and brings
# ~/lab/out back to ~/myna-lab/run/flatpak/out/DESKTOP-RELEASE/.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ACTION=$1
export E2E_DESKTOP=$2
RELEASE=$3
PROBE=${4:-}
# shellcheck source=e2e-tests/vm/lib.sh
source "$HERE/../../e2e-tests/vm/lib.sh"
RUNTIME=${FLATPAK_RUNTIME:-25.08}
SRC=$(vm_name "$RELEASE")
PREP=myna-fp-$E2E_DESKTOP-$RELEASE
RUN=$HOME/myna-lab/run/flatpak
OUT=$RUN/out/$E2E_DESKTOP-$RELEASE
boot() { # NEW FROM
    lxc delete --force "$1" 2>/dev/null
    lxc copy "$2" "$1" -s vms -c limits.cpu="${FP_CPUS:-$E2E_VM_CPUS}" -c limits.memory="${FP_MEMORY:-$E2E_VM_MEMORY}" || return 1
    lxc start "$1" || return 1
    for _ in $(seq 120); do on_vm "$1" "$(session_up)" >/dev/null 2>&1 && return 0; sleep 1; done
    echo "no desktop in $1" >&2
    return 1
}
case $ACTION in
prep)
    # Starts from the last prepared copy when there is one: the runtime is gigabytes.
    from=$SRC/bare
    lxc config show "$PREP/ready" >/dev/null 2>&1 && from=$PREP/ready
    boot "$PREP-tmp" "$from" || exit 1
    # The rig's virtual microphone, as provision.sh writes it (one source of truth).
    sed -n '/50-myna-e2e-mic.conf <<CONF/,/^CONF/p' "$HERE/../../e2e-tests/vm/provision.sh" | sed '1d;$d' > "$RUN/mic.conf"
    lxc file push -q "$RUN/mic.conf" "$PREP-tmp/tmp/mic.conf"
    on_vm "$PREP-tmp" "sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q flatpak jq pipewire-bin gir1.2-gtk-4.0 python3-pyqt6 \
        && sudo install -D -m644 /tmp/mic.conf /etc/pipewire/pipewire.conf.d/50-myna-e2e-mic.conf \
        && systemctl --user restart pipewire pipewire-pulse wireplumber \
        && flatpak --user remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo \
        && flatpak --user install -y --noninteractive flathub org.freedesktop.Platform//$RUNTIME" || exit 1
    lxc stop "$PREP-tmp" && lxc delete --force "$PREP" 2>/dev/null
    lxc rename "$PREP-tmp" "$PREP" && lxc snapshot "$PREP" ready && echo "prepared $PREP/ready" ;;
base)
    # The speech side of a real build, once per image: a managed Python 3.13 and
    # the Parakeet environment built into /app (flatpak build, network on, the
    # same path it runs from), and the int8 model in the app's data directory.
    # Needs ~/myna-lab/run/flatpak/uv (a static uv) and the model in
    # ~/.cache/myna/models on this host.
    VM=$PREP-base-tmp
    boot "$VM" "$PREP/ready" || exit 1
    tar -C "$HERE/../.." -cf "$RUN/server.tar" server/pyproject.toml server/uv.lock server/src server/native 2>/dev/null \
        || tar -C "$HERE/../.." -cf "$RUN/server.tar" server/pyproject.toml server/uv.lock server/src
    lxc file push -q "$RUN/server.tar" "$RUN/uv" "$VM/home/ubuntu/"
    on_vm "$VM" 'rm -rf ~/fp-base && mkdir -p ~/fp-base/app/files/bin ~/fp-base/app/files/src && tar -C ~/fp-base/app/files/src -xf ~/server.tar \
        && install -m755 ~/uv ~/fp-base/app/files/bin/uv && rm ~/server.tar ~/uv
        cat > ~/fp-base/app/metadata <<M
[Application]
name=com.canonical.Myna
runtime=org.freedesktop.Platform/x86_64/'"$RUNTIME"'
sdk=org.freedesktop.Platform/x86_64/'"$RUNTIME"'
command=true
M
        flatpak build --share=network --env=UV_PYTHON_INSTALL_DIR=/app/python --env=UV_PYTHON_PREFERENCE=only-managed \
            --env=UV_CACHE_DIR=/var/tmp/uv-cache --env=UV_PROJECT_ENVIRONMENT=/app/lib/myna/parakeet ~/fp-base/app \
            sh -c "uv python install 3.13 && uv sync --project /app/src/server --frozen --no-dev --no-editable --extra parakeet --python 3.13 \
                && find /app/lib/myna/parakeet/bin -type f ! -name \"python*\" -delete; rm -rf /app/src; ls /app/lib/myna/parakeet/bin" 2>&1 | tail -n 20' || exit 1
    on_vm "$VM" 'mkdir -p ~/.var/app/com.canonical.Myna/data/myna/models'
    lxc file push -q -r "$HOME/.cache/myna/models/parakeet-tdt-0.6b-v3-int8" "$VM/home/ubuntu/.var/app/com.canonical.Myna/data/myna/models/"
    on_vm "$VM" 'du -sh ~/fp-base ~/.var/app/com.canonical.Myna'
    lxc stop "$VM" && lxc delete --force "$PREP-base" 2>/dev/null
    lxc rename "$VM" "$PREP-base" && lxc snapshot "$PREP-base" base && echo "base snapshot taken on $PREP-base" ;;
gnome-runtime)
    # The GNOME runtime (GTK 4, libadwaita: what the HUD links) into the base
    # image; its snapshot is taken again.
    VM=$PREP-base-tmp
    boot "$VM" "$PREP-base/base" || exit 1
    on_vm "$VM" "flatpak --user install -y --noninteractive flathub org.gnome.Platform//${FP_GNOME:-49}" || exit 1
    lxc stop "$VM" && lxc delete --force "$PREP-base" 2>/dev/null
    lxc rename "$VM" "$PREP-base" && lxc snapshot "$PREP-base" base && echo "gnome runtime in $PREP-base/base" ;;
run)
    copy=$PREP-run-$$
    trap 'lxc delete --force "$copy" >/dev/null 2>&1' EXIT
    # FP_BASE=1: the copy of the image that also holds the speech environment and model.
    if [ -n "${FP_BASE:-}" ]; then boot "$copy" "$PREP-base/base" || exit 1; else boot "$copy" "$PREP/ready" || exit 1; fi
    on_vm "$copy" 'rm -rf ~/lab && mkdir -p ~/lab/out'
    for f in "$RUN"/push/*; do
        [ -f "$f" ] && lxc file push -q --uid 1000 --gid 1000 "$f" "$copy/home/ubuntu/lab/"
    done
    on_vm "$copy" "cd ~/lab && chmod +x * 2>/dev/null; LAB_DESKTOP=$E2E_DESKTOP FLATPAK_RUNTIME=$RUNTIME FP_BASE=${FP_BASE:-} FP_GNOME=${FP_GNOME:-} timeout ${LAB_PROBE_TIMEOUT:-900} bash ./$PROBE"
    rc=$?
    rm -rf "$OUT"; mkdir -p "$OUT"
    lxc file pull -q -r "$copy/home/ubuntu/lab/out/." "$OUT/"
    echo "probe exit $rc"
    exit $rc ;;
drop) lxc delete --force "$PREP" "$PREP-base" ;;
esac
