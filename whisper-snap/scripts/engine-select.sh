# shellcheck shell=bash
# Engine selection, sourced by the install, post-refresh and
# connect-plug-hardware-observe hooks.

installed_model() {
    # modelctl's engine/models commands score hardware or need an active
    # engine, neither of which works in a hook, so read the manifests directly.
    python3 - "$1" <<'PY'
import os, sys, yaml
snap, installed = os.environ["SNAP"], os.environ["SNAP_COMPONENTS"]
with open(f"{snap}/engines/{sys.argv[1]}/engine.yaml") as f:
    model = yaml.safe_load(f)["model"]
for name in [model["default"], *model["options"]]:
    with open(f"{snap}/models/{name}/model.yaml") as f:
        components = yaml.safe_load(f).get("components") or []
    if all(os.path.isdir(f"{installed}/{c}") for c in components):
        print(name)
        break
PY
}

# The cpu engine's default model (base) needs the store, which a sideload or
# an offline machine cannot reach, and a failing hook undoes the install,
# refresh or connection. modelctl keeps the active model when the engine
# offers it, so seed the first installed one, default first.
use_cpu() {
    local model
    model="$(installed_model cpu)"
    if [ -n "$model" ]; then
        snapctl set cache.active-model="$model"
    elif [ -n "$(find "$SNAP_COMPONENTS" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null)" ]; then
        # Components are sideloaded but none is a cpu model. The engine stays
        # as it is until the administrator selects one (whisper-snap/README.md).
        echo "no cpu model component is installed: deferring engine selection"
        return 0
    fi
    modelctl use-engine cpu --assume-yes "$@"
}

# amd-npu on an NPU that passes its device check, else nvidia-gpu where
# modelctl can see a usable NVIDIA GPU, else cpu. modelctl matches both
# accelerators on less than they need (amd-npu on the PCI id, nvidia-gpu on
# compute capability, not the driver's CUDA version, #49), so probe first.
# A caller sets NPU_FAILED once the NPU has failed its check here.
select_engine() {
    if [ -z "${NPU_FAILED:-}" ] && python3 -m myna.server.npu_probe --device-only; then
        modelctl use-engine amd-npu --assume-yes "$@" && return 0
        NPU_FAILED=1
    fi
    if python3 -m myna.server.cuda_probe 12.0; then
        # --auto would pick amd-npu on an XDNA2 machine that cannot run it.
        local gpu=--auto
        if python3 -m myna.server.npu_probe --present; then gpu=nvidia-gpu; fi
        modelctl use-engine "$gpu" --assume-yes "$@" && return 0
    else
        echo "selecting the cpu engine"
    fi
    use_cpu "$@"
}
