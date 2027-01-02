# shellcheck shell=bash
# Shared by the suites that run the tree itself (soak.sh, ab.sh) rather than
# the published snaps: sourced as root after lib.sh, with HERE set. The lab
# image is a bare server, so this stands in for the Workshop SDKs that give
# chug its toolchain: the same packages, the same pinned rustup and uv, the
# models and corpus the perf gate reads. Everything the tree runs runs as the
# unprivileged lab user, in the systemd user session `loginctl enable-linger`
# starts, because the gate puts the server and the daemon in `systemd-run
# --user` scopes.

REPO_DIR=$(cd "$HERE/../.." && pwd)
LAB_USER=${SUDO_USER:-ubuntu}
LAB_UID=$(id -u "$LAB_USER")
LAB_HOME=$(getent passwd "$LAB_USER" | cut -d: -f6)

# Run a command as the lab user, in its session and with its tools on PATH.
as_lab_user() {
    sudo -u "$LAB_USER" env \
        HOME="$LAB_HOME" XDG_RUNTIME_DIR="/run/user/$LAB_UID" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$LAB_UID/bus" \
        PATH="$LAB_HOME/.cargo/bin:$LAB_HOME/.local/bin:/usr/local/bin:/usr/bin:/bin" \
        TMPDIR="$LAB_HOME/tmp" UV_LINK_MODE=copy UV_PYTHON_DOWNLOADS=never \
        CARGO_TARGET_DIR="$LAB_HOME/target" \
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-Clink-arg=-fuse-ld=mold" \
        "$@"
}

# The value a Workshop hook pins (RUSTUP=1.29.1, UV_SHA256=...), so the lab
# installs what chug does and a bump moves both.
pin() { sed -n "s/^$2=//p" "$REPO_DIR/.workshop/$1/hooks/setup-base" | head -n1; }

measure_packages() {
    export DEBIAN_FRONTEND=noninteractive
    local tools=linux-tools-generic
    apt-cache show "linux-tools-$(uname -r)" >/dev/null 2>&1 && tools="linux-tools-$(uname -r) linux-tools-common"
    apt-get -q update
    # The union of the desktop, pipewire, rust and venv SDKs' packages, plus
    # what the gate itself calls: perf, Xvfb and the GTK bindings of the field.
    # shellcheck disable=SC2086 # $tools is a word list
    apt-get install -y -q --no-install-recommends \
        build-essential mold ca-certificates curl git pkg-config python3 python3-venv python3-gi \
        libpython3-all-dev gir1.2-gtk-4.0 libgtk-4-dev libadwaita-1-dev libsoup-3.0-dev \
        libglib2.0-dev libglib2.0-dev-bin blueprint-compiler libepoxy-dev libegl-dev \
        libgl1-mesa-dev ibus ibus-gtk4 fcitx5 libfcitx5core-dev fcitx5-modules-dev cmake \
        xdg-desktop-portal dbus dbus-daemon xvfb xdotool gettext locales \
        libpipewire-0.3-dev libclang-dev pipewire pipewire-audio-client-libraries wireplumber \
        libpulse-dev gstreamer1.0-tools gstreamer1.0-plugins-base \
        gstreamer1.0-plugins-base-apps gstreamer1.0-plugins-good ffmpeg $tools
    locale-gen en_US.UTF-8
    # The gate reads instructions and context switches of the server.
    sysctl -w kernel.perf_event_paranoid=-1 || true
}

# rustup at the Workshop's pin and the channel client/rust-toolchain.toml
# names, and uv at the Workshop's pin, in the lab user's home.
measure_toolchains() {
    local rustup rustup_sha uv uv_sha channel triple
    rustup=$(pin rust RUSTUP) uv=$(pin venv UV)
    case $(uname -m) in
        x86_64)
            triple=x86_64-unknown-linux-gnu
            rustup_sha=$(pin rust RUSTUP_SHA256) uv_sha=$(pin venv UV_SHA256)
            ;;
        aarch64)
            # The .sha256 files published beside rustup 1.29.1 and uv 0.12.13:
            # the Workshop hooks pin only the x86_64 downloads.
            triple=aarch64-unknown-linux-gnu
            rustup_sha=15f6e4ce9f583b929c996c91562bad6d4454f3281de858b02cdfdef615fac433
            uv_sha=2eaa5d94f5db7b3a1a092156b9420459e42ab0217d917fe74a876309cef9b5e9
            [ "$rustup $uv" = "1.29.1 0.12.13" ] || { echo "the aarch64 pins are for rustup 1.29.1 and uv 0.12.13, the hooks say $rustup $uv" >&2; exit 1; }
            ;;
        *) echo "no tool pins for $(uname -m)" >&2; exit 1 ;;
    esac
    channel=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$REPO_DIR/client/rust-toolchain.toml")
    local dl="$LAB_HOME/tmp/dl"
    as_lab_user mkdir -p "$LAB_HOME/tmp" "$dl" "$LAB_HOME/.local/bin"
    if ! as_lab_user cargo --version >/dev/null 2>&1; then
        as_lab_user curl --retry 5 -fsSLo "$dl/rustup-init" \
            "https://static.rust-lang.org/rustup/archive/$rustup/$triple/rustup-init"
        echo "$rustup_sha  $dl/rustup-init" | sha256sum -c -
        as_lab_user chmod +x "$dl/rustup-init"
        as_lab_user "$dl/rustup-init" -y --no-modify-path --profile minimal --default-toolchain "$channel"
    fi
    if ! as_lab_user uv --version >/dev/null 2>&1; then
        as_lab_user curl --retry 5 -fsSLo "$dl/uv.tar.gz" \
            "https://github.com/astral-sh/uv/releases/download/$uv/uv-$triple.tar.gz"
        echo "$uv_sha  $dl/uv.tar.gz" | sha256sum -c -
        as_lab_user tar -xzf "$dl/uv.tar.gz" -C "$LAB_HOME/.local/bin" --strip-components=1
    fi
    as_lab_user rm -rf "$dl"
}

# The user session the gate's scopes live in, as continuity.sh starts it.
measure_session() {
    loginctl enable-linger "$LAB_USER"
    systemctl start "user@$LAB_UID.service"
    for _ in $(seq 30); do
        [ -S "/run/user/$LAB_UID/bus" ] && break
        sleep 1
    done
    as_lab_user systemd-run --user --scope -q true
}

# The engine's model under the lab user's ~/.cache/myna/models, where the gate
# looks (nemotron: the snap component's mount); prints its directory.
measure_model() {
    local models="$LAB_HOME/.cache/myna/models"
    case $1 in
        parakeet)
            as_lab_user python3 -I "$REPO_DIR/dev/parakeet/fetch_parakeet_onnx.py" >&2
            echo "$models/parakeet-tdt-0.6b-v3-int8"
            ;;
        whisper)
            as_lab_user "$REPO_DIR/dev/myna-models" install --dest "$models" "model-${WHISPER_MODEL:-small}-ct2" >&2
            echo "$models/model-${WHISPER_MODEL:-small}-ct2"
            ;;
        nemotron)
            # The store's component, as the nemotron snap ships it: the lab
            # exports nothing (7 GB of memory and NeMo for a model that is published).
            snap install --channel=latest/edge/main myna-nemotron+model-nemotron-en >&2
            local dir
            dir=$(find /snap/myna-nemotron/components/mnt/model-nemotron-en -mindepth 1 -maxdepth 1 | sort -V | tail -n1)
            [ -e "$dir/config.json" ] || { echo "no nemotron model under /snap/myna-nemotron" >&2; return 1; }
            echo "$dir"
            ;;
        *) echo "no model recipe for engine $1" >&2; return 1 ;;
    esac
}

# The language guard's detector (LAB_GUARD=none: measure without it) and the
# FLEURS corpus the gate derives its clips from.
measure_inputs() {
    if [ "${LAB_GUARD:-export}" = export ]; then
        local det="$LAB_HOME/.cache/myna/models/whisper-base-lid-onnx"
        [ -e "$det/encoder.int8.onnx" ] ||
            as_lab_user "$REPO_DIR/dev/language-detector/export_whisper_lid_onnx.py" "$det"
    fi
    [ -e "$REPO_DIR/corpus/perf-src/manifest.json" ] ||
        (cd "$REPO_DIR" && as_lab_user uv run --project server --isolated --no-dev \
            --extra benchmarker python -m myna.benchmarker download-corpus \
            --preset fleurs-test:en_us --out corpus/perf-src)
    # The clip sets perf_gate.py derives from it, so a soak needs no gate run.
    (cd "$REPO_DIR" && as_lab_user uv run --project server --isolated --no-dev --extra benchmarker \
        python -c '
import sys
sys.path.insert(0, "dev")
from pathlib import Path
import perf_gate
perf_gate.corpus(Path("corpus/perf-src"), perf_gate.CACHE / "perf-gate/corpus-20-300", 20, 300.0)')
}

# Everything the measuring suites need, ending with the lab user owning out/.
measure_setup() {
    chown -R "$LAB_USER" "$HERE/out" "$REPO_DIR"
    measure_packages
    measure_session
    measure_toolchains
    measure_inputs
}

# Build one tree's release myna and myna-desktop into DIR/{myna,myna-desktop}.
measure_build() {
    local tree=$1 dir=$2
    # shellcheck disable=SC2016 # $1 is the inner shell's
    as_lab_user bash -c 'cd "$1/client" && cargo build --release -q -p myna-cli -p myna-desktop' _ "$tree"
    as_lab_user mkdir -p "$dir"
    as_lab_user cp "$LAB_HOME/target/release/myna" "$LAB_HOME/target/release/myna-desktop" "$dir/"
}

# Parakeet on the NVIDIA GPU under the tree's server: the driver gpu-prepare.sh
# installs, loaded without that suite's reboot, and the published snap's
# gpu-nvidia and fp32 model components, which are the CUDA stack the engine
# ships. Sets CUDA_MODEL and writes out/cuda-python, a python that puts the
# component ahead of the venv's CPU onnxruntime as the snap's engine does.
measure_cuda() {
    local v=580-open
    apt-get install -y -q ubuntu-drivers-common "nvidia-driver-$v"
    apt-get install -y -q "linux-modules-nvidia-$v-$(uname -r)" \
        || apt-get install -y -q "linux-modules-nvidia-$v-generic-hwe-24.04"
    # The lab image's nouveau owns the card until a reboot; let it go instead.
    if lsmod | grep -q '^nouveau'; then
        printf 'blacklist nouveau\noptions nouveau modeset=0\n' > /etc/modprobe.d/myna-soak-nouveau.conf
        modprobe -r nouveau || for d in /sys/bus/pci/drivers/nouveau/0000:*; do
            [ -e "$d" ] && echo "${d##*/}" > /sys/bus/pci/drivers/nouveau/unbind
        done
        lsmod | grep nouveau || true
    fi
    modprobe nvidia || { dmesg | grep -i -E 'nvidia|nvrm' | tail -30; mokutil --sb-state || true; return 1; }
    modprobe nvidia_uvm
    nvidia-smi
    snap install --channel=latest/edge/main myna-parakeet+gpu-nvidia+model-parakeet-fp32 >&2
    local rev site dir
    rev=$(snap list myna-parakeet | awk 'NR==2 {print $3}')
    site=/snap/myna-parakeet/components/$rev/gpu-nvidia/site-packages
    dir=/snap/myna-parakeet/components/$rev/model-parakeet-fp32
    if [ ! -d "$site/nvidia" ] || [ ! -e "$dir/encoder-model.onnx" ]; then
        { find "/snap/myna-parakeet/components/$rev" -maxdepth 2 >&2; echo "no gpu-nvidia or fp32 component of myna-parakeet $rev"; } >&2
        return 1
    fi
    cat > "$HERE/out/cuda-python" <<PY
#!/bin/bash
export PYTHONPATH="$site:\${PYTHONPATH:-}"
export LD_LIBRARY_PATH="$site/nvidia/cu13/lib:$site/nvidia/cudnn/lib:\${LD_LIBRARY_PATH:-}"
exec python "\$@"
PY
    chmod 755 "$HERE/out/cuda-python"
    export CUDA_MODEL=$dir
}
