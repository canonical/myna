#!/usr/bin/env bash
# Flatpak spike VMs on the lab host: a copy-on-write copy of an e2e VM's `bare`
# snapshot with flatpak and the runtime installed once (`prep`), then a throwaway
# copy of that per probe run (`run`), and `drop` to delete it all. Every VM is on
# the zfs pool of its source (vms). Run on the lab host, from a synced checkout:
#   flatpak-vm.sh prep|run|drop DESKTOP RELEASE [PROBE [FILE...]]
# `run` pushes PROBE and FILE... from ~/myna-lab/run/flatpak/push/ and brings
# ~/lab/out back to ~/myna-lab/run/flatpak/out/DESKTOP-RELEASE/.
# shellcheck disable=SC2016 # what runs in the VM is quoted for the VM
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
    for _ in $(seq "${FP_BOOT_WAIT:-120}"); do on_vm "$1" "$(session_up)" >/dev/null 2>&1 && return 0; sleep 1; done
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
        && flatpak --user install -y --noninteractive flathub org.gnome.Platform//${FP_GNOME:-50}" || exit 1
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
build)
    # `make flatpak` in a copy of the base image: flatpak-builder, the GNOME
    # SDK and the Rust and LLVM extensions installed from flathub, the tree
    # (working copy, as pushed) built twice for a reproducibility check. The
    # VM stays (FP_KEEP) for running what it built; drop deletes it.
    VM=$PREP-build
    b='$HOME/myna/flatpak/build'
    # An extension's manifest.json records the app's commit id, which carries its
    # parent and date: it differs by build, so the app's content checksum stands in.
    HASH="(cd $b/com.canonical.Myna/files && sha256sum bin/* lib/libgtk4-layer-shell.so.0; cd $b && find engine-parakeet/files model-parakeet-int8/files engine-whisper/files model-tiny-ct2/files -type f ! -name manifest.json | sort | xargs sha256sum; ostree --repo=$b/repo log app/com.canonical.Myna/x86_64/master | grep -m 1 ContentChecksum)"
    if lxc config show "$VM" >/dev/null 2>&1; then
        lxc start "$VM" 2>/dev/null; wait_ready "$VM" || exit 1
    else
        FP_CPUS=${FP_CPUS:-16} FP_MEMORY=${FP_MEMORY:-24GiB} boot "$VM" "$PREP/ready" || exit 1
        # The SDKs and two builds take more than the image's disk.
        lxc config device override "$VM" root size=60GiB >/dev/null 2>&1 || lxc config device set "$VM" root size=60GiB
        on_vm "$VM" 'd=$(findmnt -no SOURCE /); sudo growpart "/dev/$(lsblk -no PKNAME "$d")" 1 >/dev/null; sudo resize2fs "$d" >/dev/null; df -h / | tail -n 1'
    fi
    tar -C "$HERE/../.." --exclude=./client/target --exclude=./flatpak/build --exclude=./.git -cf "$RUN/tree.tar" .
    lxc file push -q "$RUN/tree.tar" "$RUN/uv" "$VM/home/ubuntu/"
    lxc exec "$VM" -- install -m755 /home/ubuntu/uv /usr/local/bin/uv
    # A run that died inside the network cut leaves the VM without a route.
    on_vm "$VM" 'ip route show default | grep -q . || sudo ip route add $(head -n 1 ~/route.txt)'
    on_vm "$VM" 'df -h / | tail -n 1; sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q flatpak-builder python3-packaging git \
        && flatpak --user install -y --noninteractive flathub org.gnome.Sdk//50 org.freedesktop.Sdk.Extension.rust-stable//25.08 org.freedesktop.Sdk.Extension.llvm21//25.08 \
        && rm -rf ~/myna && mkdir ~/myna && tar -C ~/myna -xf ~/tree.tar && rm ~/tree.tar && cd ~/myna && git init -q && git add -A' || exit 1
    # A first run records the commits the SDKs came as (flatpak/pins, to be committed).
    on_vm "$VM" 'cd ~/myna && if grep -q PENDING flatpak/pins; then dev/flatpak-build.sh --pin; fi; grep -v "^#" flatpak/pins'
    # Build 1: everything, as `make flatpak`. Build 2: from nothing again (no cache),
    # fetch first, then the network cut for the build proper.
    on_vm "$VM" "cd ~/myna && MYNA_VERSION=${MYNA_VERSION:-} /usr/bin/time -f 'build 1: %e s' dev/flatpak-build.sh 2>&1 | tail -n 40" || echo "build 1 failed"
    on_vm "$VM" "$HASH > ~/hashes-1.txt; wc -l < ~/hashes-1.txt; flatpak-builder --version"
    on_vm "$VM" "cd ~/myna && export MYNA_VERSION=${MYNA_VERSION:-} FLATPAK_BUILDER_ARGS=--disable-cache && FLATPAK_PHASE=fetch dev/flatpak-build.sh 2>&1 | tail -n 3
        ip route show default > ~/route.txt; sudo ip route flush default
        echo network after the cut: \$(curl -sS -m 5 -o /dev/null -w '%{http_code}' https://flathub.org 2>&1 | tail -n 1)
        FLATPAK_PHASE=build /usr/bin/time -f 'build 2, offline: %e s' dev/flatpak-build.sh 2>&1 | tail -n 40
        sudo ip route add \$(head -n 1 ~/route.txt)
        $HASH > ~/hashes-2.txt"
    on_vm "$VM" 'diff ~/hashes-1.txt ~/hashes-2.txt && echo "REPRODUCIBLE: both builds give the same binaries"'
    # What the build made, installed as a user would from a remote, and kept as `built`.
    on_vm "$VM" 'flatpak --user remote-add --if-not-exists --no-gpg-verify myna-local file://$HOME/myna/flatpak/build/repo \
        && flatpak --user install -y --noninteractive myna-local com.canonical.Myna com.canonical.Myna.Engine.parakeet com.canonical.Myna.Model.parakeet-int8 com.canonical.Myna.Engine.whisper com.canonical.Myna.Model.tiny-ct2 2>&1 | tail -n 5; flatpak --user list --columns=application,size,origin' || exit 1
    lxc stop "$VM" && { lxc delete "$VM/built" 2>/dev/null; lxc snapshot "$VM" built; } && lxc start "$VM"
    # The repo, for the other desktops' images (`install`).
    wait_ready "$VM" && on_vm "$VM" 'tar -C ~/myna/flatpak/build -cf ~/repo.tar repo' && lxc file pull -q "$VM/home/ubuntu/repo.tar" "$RUN/repo.tar"
    echo "build VM $VM left running, snapshot built (drop deletes it)" ;;
install)
    # The repo `build` made (repo.tar), installed into a copy of this desktop's
    # prepared image the way a user would from a remote: $PREP-built/built.
    VM=$PREP-built-tmp
    boot "$VM" "$PREP/ready" || exit 1
    lxc file push -q "$RUN/repo.tar" "$VM/home/ubuntu/"
    on_vm "$VM" 'rm -rf ~/repo && tar -C ~ -xf ~/repo.tar && rm ~/repo.tar \
        && flatpak --user remote-add --if-not-exists --no-gpg-verify myna-local file://$HOME/repo \
        && flatpak --user install -y --noninteractive myna-local com.canonical.Myna com.canonical.Myna.Engine.parakeet com.canonical.Myna.Model.parakeet-int8 com.canonical.Myna.Engine.whisper com.canonical.Myna.Model.tiny-ct2 2>&1 | tail -n 3' || exit 1
    lxc stop "$VM" && lxc delete --force "$PREP-built" 2>/dev/null
    lxc rename "$VM" "$PREP-built" && lxc snapshot "$PREP-built" built && echo "installed in $PREP-built/built" ;;
run)
    copy=$PREP-run-$$
    trap 'lxc delete --force "$copy" >/dev/null 2>&1' EXIT
    # FP_BASE=1: the copy of the image that also holds the speech environment and model.
    # FP_SRC=VM/SNAPSHOT: an image of your own (the build VM's `built`, with the app installed).
    [ -n "${FP_PREBUILT:-}" ] && FP_SRC=${FP_SRC:-$PREP-built/built}
    if [ -n "${FP_SRC:-}" ]; then boot "$copy" "$FP_SRC" || exit 1
    elif [ -n "${FP_BASE:-}" ]; then boot "$copy" "$PREP-base/base" || exit 1
    else boot "$copy" "$PREP/ready" || exit 1; fi
    on_vm "$copy" 'rm -rf ~/lab && mkdir -p ~/lab/out'
    for f in "$RUN"/push/*; do
        [ -f "$f" ] && lxc file push -q --uid 1000 --gid 1000 "$f" "$copy/home/ubuntu/lab/"
    done
    on_vm "$copy" "cd ~/lab && chmod +x * 2>/dev/null; LAB_DESKTOP=$E2E_DESKTOP FLATPAK_RUNTIME=$RUNTIME FP_BASE=${FP_BASE:-} FP_GNOME=${FP_GNOME:-} FP_PREBUILT=${FP_PREBUILT:-} timeout ${LAB_PROBE_TIMEOUT:-900} bash ./$PROBE"
    rc=$?
    rm -rf "$OUT"; mkdir -p "$OUT"
    lxc file pull -q -r "$copy/home/ubuntu/lab/out/." "$OUT/"
    echo "probe exit $rc"
    exit $rc ;;
drop) lxc delete --force "$PREP" "$PREP-base" "$PREP-build" "$PREP-built" ;;
esac
