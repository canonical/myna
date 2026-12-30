"""Packaging invariants across the inference snaps.

These are the checks that would have caught, in seconds and without a VM, two
bugs that instead surfaced as a benchmark run dying halfway through:

- parakeet and sherpa shipped no ``pciutils``, so ``modelctl use-engine`` died
  with "executing lspci: executable file not found in $PATH", leaving the snap
  with no active engine and a daemon that exited 1 on every start (fixed
  upstream in v2.0.0-beta.6: modelctl now uses lscompute and reads /sys
  directly, so staging pciutils is no longer needed - the assertion below now
  guards against re-adding it);
- their CLI app and install hook declared no ``hardware-observe`` plug, so even
  with hardware detection present the scoring behind ``show-engine`` could not
  read ``/sys``.

Both were invisible to the existing suites: the unit tests never look at
packaging, and the spread e2e ran only the fake backend. A snapcraft.yaml is
data, so assert against it directly - the cheapest possible place to notice
that one snap has drifted from its siblings.

Scope: the *inference* snaps (the ones exposing modelctl + the session socket).
The client is excluded. The fake backend has no modelctl, so it joins only the
provider-share checks.
"""

from __future__ import annotations

import ast
import importlib.util
import os
import re
import shutil
import subprocess
import sys
from collections.abc import Iterable
from pathlib import Path

import pytest
import yaml

from myna.server import profiles

# Reads the repository outside server/ (see [tool.mutmut] in pyproject.toml).
pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]

# dir -> snap name. Kept explicit rather than globbed: a new inference snap
# should be a deliberate addition here, not something that silently opts out.
INFERENCE_SNAPS = {
    "whisper-snap": "myna-whisper",
    "parakeet-snap": "myna-parakeet",
    "funasr-snap": "myna-funasr",
    "nemotron-snap": "myna-nemotron",
    "indicconformer-snap": "myna-indicconformer",
}

# The inference-snaps-cli (modelctl) release every snap must pin. One version
# across all snaps: manifest semantics (runtime `name`, model identifiers,
# status entrypoints) move with the CLI, and a drifted snap breaks silently.
MODELCTL_RELEASE = "v2.0.0-beta.18"

# Every snap exposing a backend over the inference-provider content interface.
PROVIDER_SNAPS = sorted([*INFERENCE_SNAPS, "fake-snap"])
SHARE_DIR = "$SNAP_COMMON/share/provider"
SOCKET_PATH = f"{SHARE_DIR}/myna.sock"


def _recipe(snap_dir: str) -> dict:
    path = REPO_ROOT / snap_dir / "snap" / "snapcraft.yaml"
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def _daemon_app(recipe: dict) -> tuple[str, dict]:
    """The server: the one app declaring `daemon`."""
    for name, app in (recipe.get("apps") or {}).items():
        if isinstance(app, dict) and "daemon" in app:
            return name, app
    raise AssertionError(f"{recipe.get('name')}: no daemon app")


def _cli_app(recipe: dict) -> tuple[str, dict]:
    """The modelctl app: the one that is not the daemon."""
    for name, app in (recipe.get("apps") or {}).items():
        if isinstance(app, dict) and "daemon" not in app:
            return name, app
    raise AssertionError(f"{recipe.get('name')}: no non-daemon app")


def _launchers(snap_dir: str) -> list[Path]:
    """Scripts on the daemon's path to myna-server: the service script and engines."""
    root = REPO_ROOT / snap_dir
    return sorted([*root.glob("scripts/*"), *root.glob("engines/*/server")])


def _commands(script: str) -> list[str]:
    """Logical shell lines, backslash continuations joined."""
    return [" ".join(line.split()) for line in re.sub(r"\\\n", " ", script).splitlines()]


def _server_execs(path: Path) -> list[str]:
    """The `exec` lines that start myna-server."""
    return [
        c
        for c in _commands(path.read_text(encoding="utf-8"))
        if c.startswith("exec ") and ("myna-server" in c or "myna.server" in c)
    ]


@pytest.fixture(params=sorted(INFERENCE_SNAPS), ids=sorted(INFERENCE_SNAPS))
def snap(request) -> tuple[str, str, dict]:
    snap_dir = request.param
    return snap_dir, INFERENCE_SNAPS[snap_dir], _recipe(snap_dir)


def test_name_matches_the_directory_mapping(snap) -> None:
    snap_dir, expected, recipe = snap
    assert recipe["name"] == expected, (
        f"{snap_dir} builds {recipe['name']!r}; the benchmark runner and spread "
        f"tasks resolve artifacts by name and would look for {expected!r}"
    )


def test_name_is_namespaced_after_the_directory(snap) -> None:
    """Every inference snap packs as ``myna-<adapter>``.

    The mapping above is hand-maintained, so on its own it would happily
    record a snap that dropped out of the namespace. Deriving the expected
    name from the directory makes the invariant the thing under test: the
    directory stays ``<adapter>-snap`` (it is where the adapter's sources
    live), the snap is namespaced for the store.
    """
    snap_dir, expected, _ = snap
    adapter = snap_dir.removesuffix("-snap")
    assert expected == f"myna-{adapter}", (
        f"{snap_dir} maps to {expected!r}, not 'myna-{adapter}' - inference "
        "snaps are namespaced myna-* so they do not collide in the store"
    )


def test_cli_app_is_named_after_the_adapter(snap) -> None:
    """modelctl answers on ``<snap>.<adapter>``, never on the bare snap name.

    snapd exposes an app under its bare snap name only when the two match,
    and namespacing means they never do. Spread's MODELCTL, the benchmark
    configs' `cli:`, and every README invocation are spelled that way; this
    is what stops a snap renaming its app and silently breaking all three.
    """
    snap_dir, name, recipe = snap
    app_name, _ = _cli_app(recipe)
    assert app_name == snap_dir.removesuffix("-snap"), (
        f"{name}: modelctl app is {app_name!r}, so its entry point is "
        f"{name}.{app_name} - callers expect {name}.{snap_dir.removesuffix('-snap')}"
    )


def test_pins_the_shared_modelctl_release(snap) -> None:
    """Every cli part pulls the same modelctl release tarball."""
    _snap_dir, name, recipe = snap
    cli = (recipe.get("parts") or {}).get("cli") or {}
    sources = cli.get("source") or []
    urls = [s[f"on {arch}"] for s in sources for arch in ("amd64", "arm64") if f"on {arch}" in s]
    assert urls, f"{name}: cli part has no per-arch source URLs"
    for url in urls:
        assert f"/download/{MODELCTL_RELEASE}/" in url, (
            f"{name}: cli part does not pin {MODELCTL_RELEASE}: {url}"
        )


def _packages(entries) -> list[str]:
    """A part's package list with `on <arch>:` groups flattened: snapcraft
    lets a list carry packages for one architecture only."""
    flat: list[str] = []
    for entry in entries or []:
        flat += _packages(next(iter(entry.values()))) if isinstance(entry, dict) else [entry]
    return flat


def test_no_lspci_leftover(snap) -> None:
    """modelctl >= v2.0.0-beta.6 uses lscompute (/sys), not the lspci binary.

    Staging pciutils is dead weight that looks load-bearing; the friendly
    device names it provided come from the pci.ids database, not the binary.
    """
    _snap_dir, name, recipe = snap
    parts = recipe.get("parts") or {}
    staged = {pkg for part in parts.values() for pkg in _packages(part.get("stage-packages"))}
    assert "pciutils" not in staged, (
        f"{name}: a part still stages pciutils, but modelctl no longer shells "
        "out to lspci - drop it"
    )


def test_cli_app_can_read_hardware(snap) -> None:
    _, name, recipe = snap
    app_name, app = _cli_app(recipe)
    plugs = set(app.get("plugs") or [])
    assert "hardware-observe" in plugs, (
        f"{name}: app {app_name!r} does not plug hardware-observe, so modelctl's "
        "hardware detection cannot read /sys"
    )


def test_install_hook_can_read_hardware(snap) -> None:
    """The hook selects the engine at install; it needs the same access."""
    _, name, recipe = snap
    hook = (recipe.get("hooks") or {}).get("install")
    assert isinstance(hook, dict), f"{name}: no install hook declared in snapcraft.yaml"
    assert "hardware-observe" in set(hook.get("plugs") or []), (
        f"{name}: the install hook does not plug hardware-observe, so engine "
        "selection at install time cannot detect the machine"
    )


def _hook_text(snap_dir: str, hook: str) -> str:
    """A hook's text with the scripts it sources from $SNAP/bin inlined."""
    text = (REPO_ROOT / snap_dir / "snap" / "hooks" / hook).read_text(encoding="utf-8")
    for script in re.findall(r'^\s*\. "\$SNAP/bin/([\w.-]+)"', text, flags=re.M):
        text += (REPO_ROOT / snap_dir / "scripts" / script).read_text(encoding="utf-8")
    return text


def test_the_scripts_hooks_source_are_staged_where_they_look(snap) -> None:
    """The hook tests stage every script under bin/; the snap must too."""
    snap_dir, name, recipe = snap
    organize = ((recipe.get("parts") or {}).get("scripts") or {}).get("organize") or {}
    for hook in sorted((REPO_ROOT / snap_dir / "snap" / "hooks").glob("*")):
        text = hook.read_text(encoding="utf-8")
        for script in re.findall(r'^\s*\. "\$SNAP/bin/([\w.-]+)"', text, flags=re.M):
            assert organize.get(script) == "bin/", f"{name}: {hook.name} sources unstaged {script}"


def test_install_hook_activates_an_engine(snap) -> None:
    """A snap with no active engine has a daemon that exits 1 on every start.

    Either form is fine: `--auto` where there is a real choice, or an explicit
    name where the snap ships exactly one engine (auto would demand hardware
    scoring to answer a question with one possible answer).
    """
    snap_dir, name, _ = snap
    hook = _hook_text(snap_dir, "install")
    assert "use-engine" in hook, (
        f"{name}: the install hook never runs `modelctl use-engine`, so a fresh "
        "install has no active engine and `show-engine`/`status` fail"
    )


def test_single_cpu_engine_snaps_activate_it_by_name(snap) -> None:
    """One CPU engine means hardware scoring has one possible answer.

    Selecting by name also survives a sideload, where hardware-observe is not
    auto-connected and `--auto` would leave the snap with no active engine.
    A snap whose only engine is nvidia-gpu is not covered: refusing to
    activate on a machine that cannot run it is the honest outcome.
    """
    snap_dir, name, _ = snap
    engines = [p.name for p in (REPO_ROOT / snap_dir / "engines").iterdir() if p.is_dir()]
    if engines != ["cpu"]:
        return
    hook = _hook_text(snap_dir, "install")
    assert "use-engine cpu" in hook, (
        f"{name}: ships only a cpu engine but the install hook does not select it "
        "by name, so a sideloaded install can end up with no active engine"
    )
    assert "use-engine --auto" not in hook, (
        f"{name}: ships only a cpu engine, so the install hook must not ask "
        "modelctl to score hardware for the one possible answer"
    )


def _engines(snap_dir: str) -> list[str]:
    return sorted(p.name for p in (REPO_ROOT / snap_dir / "engines").iterdir() if p.is_dir())


MULTI_ENGINE_SNAPS = sorted(d for d in INFERENCE_SNAPS if len(_engines(d)) > 1)
RESELECT_HOOK = "connect-plug-hardware-observe"


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_install_without_hardware_observe_falls_back_to_cpu(snap_dir: str) -> None:
    """The reselect hook skips a snap with no active engine, taking it for one
    whose install hook has not run yet; an install hook that selected nothing
    would leave a daemon that exits on every start, forever."""
    hook = _hook_text(snap_dir, "install")
    assert any("use-engine cpu" in c for c in _commands(hook)), (
        f"{INFERENCE_SNAPS[snap_dir]}: the install hook has no cpu fallback, so a "
        "sideload without hardware-observe has no active engine"
    )


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_multi_engine_snaps_declare_the_reselect_hook(snap_dir: str) -> None:
    """Without hardware-observe the install hook cannot score, so the snap starts
    on cpu (or nothing); connecting the plug later must re-select, or a GPU
    machine stays on cpu until someone runs `use-engine --auto` by hand."""
    name = INFERENCE_SNAPS[snap_dir]
    hook = (_recipe(snap_dir).get("hooks") or {}).get(RESELECT_HOOK)
    assert isinstance(hook, dict), f"{name}: no {RESELECT_HOOK} hook declared in snapcraft.yaml"
    assert "hardware-observe" in set(hook.get("plugs") or []), (
        f"{name}: {RESELECT_HOOK} does not plug hardware-observe, so it cannot score"
    )


NVIDIA = 0x10DE


def _nvidia_devices(snap_dir: str) -> list[tuple[str, dict]]:
    found = []
    for path in sorted((REPO_ROOT / snap_dir / "engines").glob("*/engine.yaml")):
        devices = yaml.safe_load(path.read_text(encoding="utf-8")).get("devices") or {}
        for device in (devices.get("allof") or []) + (devices.get("anyof") or []):
            if device.get("vendor-id") == NVIDIA:
                found.append((path.parent.name, device))
    return found


@pytest.mark.parametrize("snap_dir", sorted(d for d in INFERENCE_SNAPS if _nvidia_devices(d)))
def test_nvidia_engines_match_on_the_gpus_compute_capability(snap_dir: str) -> None:
    """A Pascal card matched on the vendor alone got the CUDA 13 engine and
    failed at cublasCreate (#56). modelctl reads the capability through
    nvidia-smi; without it the key is never reported and never matches."""
    name = INFERENCE_SNAPS[snap_dir]
    for engine, device in _nvidia_devices(snap_dir):
        assert str(device.get("compute-capability", "")).startswith(">="), (
            f"{name}: engines/{engine} matches any NVIDIA GPU, however old"
        )
    part = _recipe(snap_dir)["parts"].get("nvidia-smi") or {}
    assert "/usr/bin/nvidia-smi" in part.get("override-build", ""), (
        f"{name}: no nvidia-smi staged, so modelctl never sees a compute capability"
    )


def _fake_python(
    bin_dir: Path,
    *,
    gpu: bool,
    npu: bool = False,
    npu_present: bool | None = None,
    calls: str = "/dev/null",
) -> None:
    """The snap's python3, with the CUDA and NPU probes scripted: real probes
    would answer for whatever machine runs the suite. A full NPU probe is logged
    to `calls`, as it runs a transcription on the NPU. `npu` is its verdict,
    `npu_present` whether the machine has an XDNA2 at all."""
    present = npu if npu_present is None else npu_present
    python = bin_dir / "python3"
    python.write_text(
        f"""#!/bin/sh
case "$1 $2" in
    "-m myna.server.cuda_probe") exit {0 if gpu else 1} ;;
    "-m myna.server.npu_probe")
        case "$3" in
            --present) exit {0 if present else 1} ;;
            --device-only) exit {0 if npu else 1} ;;
        esac
        echo npu_probe >> {calls}; exit {0 if npu else 1} ;;
esac
exec {sys.executable} "$@"
""",
        encoding="utf-8",
    )
    python.chmod(0o755)


def _fake_snap(snap_dir: str, tmp_path: Path) -> Path:
    """$SNAP as the hooks see it: engines/ and models/ from the source tree,
    and scripts/ staged under bin/ as the snap's `scripts` part puts them."""
    root = REPO_ROOT / snap_dir
    snap = tmp_path / "snap"
    (snap / "bin").mkdir(parents=True)
    for tree in ("engines", "models"):
        (snap / tree).symlink_to(root / tree)
    for script in (root / "scripts").glob("*"):
        (snap / "bin" / script.name).symlink_to(script)
    return snap


def _components(tmp_path: Path, components: Iterable[str]) -> Path:
    comps = tmp_path / "components"
    comps.mkdir()
    for component in components:
        (comps / component).mkdir()
    return comps


def _run_reselect_hook(
    snap_dir: str,
    tmp_path: Path,
    *,
    status: str,
    use_engine_rc: int = 0,
    gpu: bool = True,
    npu: bool = False,
    npu_present: bool | None = None,
    hook: str = RESELECT_HOOK,
    components: tuple[str, ...] = ("model-base",),
    auto_rc: int | None = None,
    active_model: str = "",
    idle: str = "",
    migrated: bool = False,
):
    """Run a hook that re-selects an installed snap's engine against fake
    modelctl/snapctl (hardware-observe connected); return the calls."""
    import subprocess

    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    calls = tmp_path / "calls"
    _fake_python(bin_dir, gpu=gpu, npu=npu, npu_present=npu_present, calls=str(calls))
    fakes = {
        "snapctl": f"""#!/bin/sh
case "$1" in
    set) echo "snapctl $*" >> {calls} ;;
    get) echo "{active_model}" ;;
esac
exit 0
""",
        "modelctl": f"""#!/bin/sh
echo "$*" >> {calls}
case "$1 $2" in
    "use-engine --auto") exit {use_engine_rc if auto_rc is None else auto_rc} ;;
esac
case "$1" in
    status) printf '%s' '{status}'; [ -n '{status}' ] ;;
    get) printf '%s' '{idle}'; [ -n '{idle}' ] ;;
    use-engine) exit {use_engine_rc} ;;
esac
""",
        "logger": """#!/bin/sh
case " $* " in *" --stderr "*) cat >&2 ;; *) cat >/dev/null ;; esac
""",
    }
    for tool, body in fakes.items():
        (bin_dir / tool).write_text(body, encoding="utf-8")
        (bin_dir / tool).chmod(0o755)
    if migrated:
        (tmp_path / "idle-default-migrated").touch()
    result = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(REPO_ROOT / snap_dir / "snap" / "hooks" / hook)],
        env={
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "SNAP_INSTANCE_NAME": INFERENCE_SNAPS[snap_dir],
            "SNAP_COMMON": str(tmp_path),
            "SNAP": str(_fake_snap(snap_dir, tmp_path)),
            "SNAP_COMPONENTS": str(_components(tmp_path, components)),
        },
        capture_output=True,
        text=True,
        timeout=10,
    )
    ran = calls.read_text(encoding="utf-8").splitlines() if calls.exists() else []
    return result, ran


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_connecting_hardware_observe_reselects_the_engine(snap_dir: str, tmp_path: Path) -> None:
    result, ran = _run_reselect_hook(snap_dir, tmp_path, status='{"engine": "cpu"}')
    assert result.returncode == 0, result.stderr
    assert any(c.startswith("use-engine --auto --assume-yes") for c in ran), ran


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_connect_before_the_install_hook_leaves_selection_to_it(
    snap_dir: str, tmp_path: Path
) -> None:
    """At install snapd auto-connects before the install hook, which selects."""
    result, ran = _run_reselect_hook(snap_dir, tmp_path, status="")
    assert result.returncode == 0, result.stderr
    assert not any(c.startswith("use-engine") for c in ran), ran


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_a_failed_reselection_keeps_the_connection(snap_dir: str, tmp_path: Path) -> None:
    """A connect hook exiting non-zero makes snapd undo the connection."""
    result, ran = _run_reselect_hook(
        snap_dir, tmp_path, status='{"engine": "cpu"}', use_engine_rc=1
    )
    assert any(c.startswith("use-engine") for c in ran), ran
    assert result.returncode == 0, result.stderr


def _run_install_hook(
    snap_dir: str,
    tmp_path: Path,
    *,
    components: list[str],
    hardware_observe: bool = False,
    gpu: bool = False,
    npu: bool = False,
    npu_present: bool | None = None,
) -> list[str]:
    """Run an install hook without hardware-observe against fake snapctl and
    modelctl; return the calls.

    $SNAP is staged from the snap's source dir (`_fake_snap`).
    """
    import subprocess

    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    comps = _components(tmp_path, components)
    calls = tmp_path / "calls"
    root = REPO_ROOT / snap_dir
    fakes = {
        "modelctl": f"""#!/bin/sh
echo "modelctl $*" >> {calls}
""",
        "snapctl": f"""#!/bin/sh
echo "snapctl $*" >> {calls}
case "$1" in is-connected) exit {0 if hardware_observe else 1} ;; esac
""",
        "lscpu": "#!/bin/sh\nexit 1\n",
        "logger": """#!/bin/sh
case " $* " in *" --stderr "*) cat >&2 ;; *) cat >/dev/null ;; esac
""",
    }
    for tool, body in fakes.items():
        (bin_dir / tool).write_text(body, encoding="utf-8")
        (bin_dir / tool).chmod(0o755)
    # the snap's python has PyYAML
    _fake_python(bin_dir, gpu=gpu, npu=npu, npu_present=npu_present)
    result = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(root / "snap" / "hooks" / "install")],
        env={
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "SNAP_INSTANCE_NAME": INFERENCE_SNAPS[snap_dir],
            "SNAP_COMPONENTS": str(comps),
            "SNAP_COMMON": str(tmp_path),
            "SNAP": str(_fake_snap(snap_dir, tmp_path)),
        },
        capture_output=True,
        text=True,
        timeout=20,
    )
    assert result.returncode == 0, result.stderr
    return calls.read_text(encoding="utf-8").splitlines()


@pytest.mark.parametrize("gpu", [True, False], ids=["gpu", "no-gpu"])
def test_reselection_keeps_the_chosen_model(tmp_path: Path, gpu: bool) -> None:
    result, ran = _run_reselect_hook(
        "whisper-snap",
        tmp_path,
        status='{"engine": "cpu"}',
        gpu=gpu,
        components=("model-base", "model-small"),
        active_model="small",
    )
    assert result.returncode == 0, result.stderr
    assert "snapctl set cache.active-model=base" not in ran, ran


def test_nemotron_install_activates_the_bundled_multilingual_model(tmp_path: Path) -> None:
    """Settings sizes and installs only 3-5; selecting English would fetch extra weights."""
    ran = _run_install_hook("nemotron-snap", tmp_path, components=["model-nemotron-3-5"])
    engine = ran.index("modelctl use-engine cpu --assume-yes --verbose")
    assert "snapctl set cache.active-model=nemotron-3-5" in ran[:engine], ran
    assert ran[-1] == "modelctl use-engine cpu --assume-yes --verbose", ran
    assert [c for c in ran if c.startswith("modelctl set --package")] == [
        "modelctl set --package verbose=false --assume-yes",
        "modelctl set --package sleep-idle-seconds=0 --assume-yes",
        "modelctl set --package streaming=true --assume-yes",
    ], ran


@pytest.mark.parametrize(
    "components",
    [[], ["model-nemotron-en"], ["model-nemotron-en", "model-nemotron-3-5"], ["unrelated"]],
    ids=["bare", "english", "both", "unrelated"],
)
def test_nemotron_install_preserves_the_english_default(
    tmp_path: Path, components: list[str]
) -> None:
    ran = _run_install_hook("nemotron-snap", tmp_path, components=components)
    assert not any(c.startswith("snapctl set cache.active-model=") for c in ran), ran
    assert ran[-1] == "modelctl use-engine cpu --assume-yes --verbose", ran


def test_a_sideload_without_the_default_model_keeps_an_installed_one(tmp_path: Path) -> None:
    """A sideload cannot fetch the cpu engine's default (base) from the store,
    and the hook failing would fail the whole install."""
    ran = _run_install_hook("whisper-snap", tmp_path, components=["model-small"])
    engine = ran.index("modelctl use-engine cpu --assume-yes --no-restart --verbose")
    assert "snapctl set cache.active-model=small" in ran[:engine], ran


def test_an_accelerator_only_sideload_defers_the_cpu_engine(tmp_path: Path) -> None:
    """With only non-cpu weights installed, `use-engine cpu` would reach for the
    default model in the store, which a sideload cannot do, and fail the install."""
    ran = _run_install_hook("whisper-snap", tmp_path, components=["model-large-v3-turbo"])
    assert not any(c.startswith("modelctl use-engine") for c in ran), ran


def test_a_bare_install_still_selects_the_cpu_engine(tmp_path: Path) -> None:
    """A store install has no components yet: modelctl fetches the default."""
    ran = _run_install_hook("whisper-snap", tmp_path, components=[])
    assert "modelctl use-engine cpu --assume-yes --no-restart --verbose" in ran, ran


def test_the_default_model_wins_when_it_is_installed(tmp_path: Path) -> None:
    ran = _run_install_hook("whisper-snap", tmp_path, components=["model-tiny", "model-base"])
    assert "snapctl set cache.active-model=base" in ran, ran


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_install_scores_hardware_when_the_gpu_is_usable(snap_dir: str, tmp_path: Path) -> None:
    ran = _run_install_hook(
        snap_dir, tmp_path, components=["model-base"], hardware_observe=True, gpu=True
    )
    assert any(c.startswith("modelctl use-engine --auto") for c in ran), ran


@pytest.mark.parametrize("hardware", ["xdna2", "plain"])
def test_a_gpu_install_selects_an_installed_model(tmp_path: Path, hardware: str) -> None:
    """The GPU engine defaults to small. A fresh install with only gpu-nvidia and
    base selected it anyway: modelctl then asks the store for model-small, and the
    server waits for it (sideloaded, the request fails and the GPU goes unused)."""
    ran = _run_install_hook(
        "whisper-snap",
        tmp_path,
        components=["gpu-nvidia", "model-base"],
        hardware_observe=True,
        gpu=True,
        npu_present=hardware == "xdna2",
    )
    engine = next(i for i, c in enumerate(ran) if c.startswith("modelctl use-engine"))
    assert "snapctl set cache.active-model=base" in ran[:engine], ran


def test_a_gpu_install_without_any_model_leaves_the_default_to_modelctl(tmp_path: Path) -> None:
    """A store install has no weights yet: modelctl fetches the engine's default."""
    ran = _run_install_hook(
        "whisper-snap", tmp_path, components=[], hardware_observe=True, gpu=True
    )
    assert not any("cache.active-model" in c and " set " in c for c in ran), ran


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_install_keeps_the_gpu_engine_off_a_driver_it_cannot_use(
    snap_dir: str, tmp_path: Path
) -> None:
    """modelctl matches nvidia-gpu on the vendor id alone, so --auto would pick
    it, and pull gigabytes of components, for a driver the snap cannot reach
    (#49)."""
    ran = _run_install_hook(
        snap_dir, tmp_path, components=["model-base"], hardware_observe=True, gpu=False
    )
    assert any(c.startswith("modelctl use-engine cpu --assume-yes --no-restart") for c in ran), ran
    assert not any("--auto" in c for c in ran), ran


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_reselection_keeps_the_gpu_engine_off_a_driver_it_cannot_use(
    snap_dir: str, tmp_path: Path
) -> None:
    result, ran = _run_reselect_hook(snap_dir, tmp_path, status='{"engine": "cpu"}', gpu=False)
    assert result.returncode == 0, result.stderr
    assert any(c.startswith("use-engine cpu") for c in ran), ran
    assert not any("--auto" in c for c in ran), ran


@pytest.mark.parametrize("gpu", [True, False])
def test_install_selects_a_usable_npu(tmp_path: Path, gpu: bool) -> None:
    ran = _run_install_hook(
        "whisper-snap", tmp_path, components=[], hardware_observe=True, gpu=gpu, npu=True
    )
    engines = [c for c in ran if c.startswith("modelctl use-engine")]
    assert engines == ["modelctl use-engine amd-npu --assume-yes --no-restart --verbose"], ran


@pytest.mark.parametrize(
    ("gpu", "expected"), [(True, "nvidia-gpu"), (False, "cpu")], ids=["gpu", "no-gpu"]
)
def test_install_keeps_off_an_npu_it_cannot_use(tmp_path: Path, gpu: bool, expected: str) -> None:
    """modelctl matches amd-npu on the PCI id, so `--auto` would pick it on old
    firmware or without the driver."""
    ran = _run_install_hook(
        "whisper-snap",
        tmp_path,
        components=["model-base"],
        hardware_observe=True,
        gpu=gpu,
        npu_present=True,
    )
    engines = [c for c in ran if c.startswith("modelctl use-engine")]
    assert engines == [f"modelctl use-engine {expected} --assume-yes --no-restart --verbose"], ran


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
@pytest.mark.parametrize("hook", ["install", RESELECT_HOOK])
def test_the_hooks_that_probe_the_driver_may_listen(snap_dir: str, hook: str) -> None:
    """cuInit listen()s on a socket, and snapd's seccomp allows listen() only
    with network-bind. Without it the probe failed with CUDA error 304 on a
    working RTX 4080, and 0.2.3 put fresh installs there on the cpu engine."""
    plugs = set(((_recipe(snap_dir).get("hooks") or {}).get(hook) or {}).get("plugs") or [])
    assert {"opengl", "network-bind"} <= plugs, f"{INFERENCE_SNAPS[snap_dir]}: {hook} plugs {plugs}"


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_the_probes_guard_every_auto_selected_accelerator(snap_dir: str) -> None:
    """The hooks probe NVIDIA and the AMD NPU: an engine `--auto` could pick
    needs a probe of its own. Experimental engines are never auto-selected
    (modelctl select_stack.go)."""
    auto = [
        name
        for name, engine in _engine_manifests(snap_dir).items()
        if not engine.get("experimental")
    ]
    npu = ["amd-npu"] if snap_dir == "whisper-snap" else []
    assert sorted(auto) == [*npu, "cpu", "nvidia-gpu"]


def test_declares_every_engine_it_ships(snap) -> None:
    """Every engines/<name>/ dir needs its server script, and vice versa."""
    snap_dir, name, _ = snap
    engines_dir = REPO_ROOT / snap_dir / "engines"
    assert engines_dir.is_dir(), f"{name}: no engines/ directory"
    engines = [p for p in engines_dir.iterdir() if p.is_dir()]
    assert engines, f"{name}: engines/ is empty"
    for engine in engines:
        assert (engine / "server").is_file(), f"{name}: engines/{engine.name}/server missing"
        assert (engine / "engine.yaml").is_file(), (
            f"{name}: engines/{engine.name}/engine.yaml missing"
        )


def test_no_app_plugs_network(snap) -> None:
    """The offline invariant, asserted rather than only asserted in prose.

    Every one of these snaps states in its own header that weights ship as
    components and there is no runtime download. qwen nonetheless plugged
    ``network`` on its CLI app, contradicting that text and its siblings,
    with no comment saying why. ``network-bind`` on the daemon is a
    different thing: snapd's seccomp gates listen() behind it even for a Unix
    socket, so it is required and is allowed here.
    """
    _, name, recipe = snap
    for app_name, app in (recipe.get("apps") or {}).items():
        if not isinstance(app, dict):
            continue
        assert "network" not in set(app.get("plugs") or []), (
            f"{name}: app {app_name!r} plugs `network`, but this snap ships its "
            "weights as components and disclaims runtime downloads"
        )


@pytest.mark.parametrize("snap_dir", sorted(INFERENCE_SNAPS))
def test_launchers_do_not_score_hardware(snap_dir: str) -> None:
    """The daemon finds its engine without reading hardware.

    `modelctl engine` (and its `show-engine` alias) re-scores the machine,
    which fails without hardware-observe. A sideload starts without it, so a
    launcher asking that question crash-loops the daemon whichever engine is
    active; `status` reads the selection modelctl already made.
    """
    for launcher in _launchers(snap_dir):
        for command in _commands(launcher.read_text(encoding="utf-8")):
            assert command.startswith("#") or not re.search(
                r"modelctl (show-)?engine\b", command
            ), f"{launcher.relative_to(REPO_ROOT)}: {command!r} scores hardware to find the engine"


def test_hooks_dir_holds_only_hooks(snap) -> None:
    """snap/hooks/ is a namespace snapd owns, not a scratch directory.

    sherpa-snap accumulated a copy of dev/prepare.sh there. snapd ignores an
    unrecognised name, so nothing broke - it just sat looking like a hook, with
    a $SNAP-relative path computation that would have been wrong if anything
    ever ran it.
    """
    snap_dir, name, _ = snap
    known = {"install", "configure", "post-refresh", "pre-refresh", "remove", "connect-plug"}
    hooks = REPO_ROOT / snap_dir / "snap" / "hooks"
    if not hooks.is_dir():
        return
    stray = [
        p.name
        for p in hooks.iterdir()
        if p.is_file() and not any(p.name == k or p.name.startswith(f"{k}-") for k in known)
    ]
    assert not stray, f"{name}: snap/hooks/ contains non-hook files: {stray}"


def test_user_config_lives_in_modelctl_only(snap) -> None:
    """modelctl's config is the single store for user-facing settings.

    snapd's config is a second store with different reader privileges: reading
    it needs polkit interaction, which a desktop session cannot supply without
    a terminal, and a stale `snap set` value silently shadowed what myna-config
    had written through modelctl. So engine scripts read modelctl only, and no
    snap ships a configure hook that would advertise `snap set` as the way in.
    """
    snap_dir, name, _ = snap
    hook = REPO_ROOT / snap_dir / "snap" / "hooks" / "configure"
    assert not hook.is_file(), (
        f"{name}: a configure hook implies `snap set` configures this snap, but "
        "modelctl is the only store the engine scripts read"
    )
    for server in sorted((REPO_ROOT / snap_dir / "engines").glob("*/server")):
        script = server.read_text(encoding="utf-8")
        assert "snapctl get" not in script, (
            f"{name}: engines/{server.parent.name}/server reads snapd config; "
            "read the value with `modelctl get` so there is one store"
        )


def test_no_launcher_or_hook_touches_the_retired_socket_keys(snap) -> None:
    """Since v2.0.0-beta.15 `modelctl` ignores `ws.unix-socket`.

    The socket path comes from the runtime's namespace; a hook that sets the
    key or a launcher that reads it looks live and is not.
    """
    snap_dir, name, _ = snap
    root = REPO_ROOT / snap_dir
    for path in [
        *root.glob("snap/hooks/*"),
        *root.glob("engines/*/server"),
        *root.glob("scripts/*"),
    ]:
        text = path.read_text(encoding="utf-8")
        for key in ("ws.unix-socket", "socket.path"):
            assert key not in text, f"{name}: {path.relative_to(root)} still names {key}"


@pytest.mark.parametrize("snap_dir", PROVIDER_SNAPS)
def test_exposes_the_session_socket(snap_dir: str) -> None:
    """Confined clients reach the backend over the inference-provider content share."""
    slot = (_recipe(snap_dir).get("slots") or {}).get("provider")
    assert isinstance(slot, dict), f"{snap_dir}: no provider slot; confined clients cannot connect"
    assert slot.get("interface") == "content"
    assert slot.get("content") == "inference-provider", (
        f"{snap_dir}: provider slot has the wrong content id"
    )
    # write, not read: connect() on a socket through the bind mount needs rw.
    assert slot.get("source") == {"write": [SHARE_DIR]}, (
        f"{snap_dir}: provider slot must share exactly {SHARE_DIR} writable"
    )


def test_engines_bind_the_socket_modelctl_reports(snap) -> None:
    """The bound path is the one the runtime namespace derives: `<share>/myna.sock`.

    modelctl builds a ws+unix entrypoint as `<shared provider dir>/<namespace>.sock`
    (`server.sock` without a namespace), and a Myna snap's shared provider dir is
    `$SNAP_COMMON/share/provider`, the directory myna-server writes provider.env in.
    """
    snap_dir, name, _ = snap
    for path in sorted((REPO_ROOT / snap_dir / "runtimes").glob("*/runtime.yaml")):
        myna = yaml.safe_load(path.read_text(encoding="utf-8"))["servers"]["myna"]
        assert f"{SHARE_DIR}/{myna.get('namespace', 'server')}.sock" == SOCKET_PATH, (
            f"{name}: runtimes/{path.parent.name} derives a socket other than {SOCKET_PATH}"
        )
    for server in sorted((REPO_ROOT / snap_dir / "engines").glob("*/server")):
        [command] = _server_execs(server)
        assert f'--socket "{SOCKET_PATH}"' in command, (
            f"{name}: engines/{server.parent.name}/server does not bind {SOCKET_PATH}"
        )


@pytest.mark.parametrize("snap_dir", PROVIDER_SNAPS)
def test_launchers_share_the_provider(snap_dir: str) -> None:
    """Without --share-provider no provider.env is written and no consumer finds us."""
    execs = [(p, c) for p in _launchers(snap_dir) for c in _server_execs(p)]
    assert execs, f"{snap_dir}: no launcher starts myna-server"
    for path, command in execs:
        assert "--share-provider" in command.split(), (
            f"{path.relative_to(REPO_ROOT)}: myna-server is started without --share-provider"
        )


def test_fake_backend_serves_in_the_share() -> None:
    [command] = _server_execs(REPO_ROOT / "fake-snap" / "scripts" / "server.sh")
    assert f'--socket "{SOCKET_PATH}"' in command


def test_models_only_a_gpu_engine_offers_declare_their_memory(snap) -> None:
    """modelctl scores a model's `required-memory` against the card's VRAM.

    Without it the requirement is `disk-size`, the weights on disk, which says
    nothing about resident cost: a card too small for the model is let select
    it and runs out of memory mid-session.
    """
    snap_dir, name, _ = snap
    root = REPO_ROOT / snap_dir
    offered: dict[str, set[bool]] = {}
    for path in sorted((root / "engines").glob("*/engine.yaml")):
        engine = yaml.safe_load(path.read_text(encoding="utf-8"))
        allof = (engine.get("devices") or {}).get("allof") or []
        gpu = any(d.get("type") == "gpu" for d in allof)
        for model in (engine.get("model") or {}).get("options") or []:
            offered.setdefault(model, set()).add(gpu)
    for model, on_gpu in sorted(offered.items()):
        if on_gpu != {True}:
            continue
        manifest = yaml.safe_load(
            (root / "models" / model / "model.yaml").read_text(encoding="utf-8")
        )
        assert manifest.get("required-memory"), (
            f"{name}: {model} is offered on a GPU engine only and declares no required-memory"
        )


@pytest.mark.parametrize("snap_dir", PROVIDER_SNAPS)
def test_modelctl_does_not_write_provider_env(snap_dir: str) -> None:
    """myna-server writes provider.env at bind time; modelctl writes it before exec.

    modelctl's copy would stay stale if the server died, and would be written
    again over the live one at the next start.
    """
    for path in _launchers(snap_dir):
        for command in _commands(path.read_text(encoding="utf-8")):
            if "modelctl run" not in command:
                continue
            options = command.partition(" -- ")[0]
            assert "--share-provider" not in options, (
                f"{path.relative_to(REPO_ROOT)}: `modelctl run --share-provider` "
                "overwrites provider.env without UNIX_SOCKET"
            )


def test_runtimes_name_their_server_myna(snap) -> None:
    """The server key names the entrypoint in `modelctl status`, its namespace the socket."""
    snap_dir, name, _ = snap
    manifests = sorted((REPO_ROOT / snap_dir / "runtimes").glob("*/runtime.yaml"))
    assert manifests, f"{name}: no runtime manifests"
    for path in manifests:
        servers = yaml.safe_load(path.read_text(encoding="utf-8")).get("servers") or {}
        assert list(servers) == ["myna"], (
            f"{name}: runtimes/{path.parent.name} names its servers {list(servers)}, not [myna]"
        )
        assert servers["myna"].get("namespace") == "myna", (
            f"{name}: runtimes/{path.parent.name} has no namespace, so modelctl derives "
            "server.sock, which nothing binds"
        )


def test_streaming_toggle_is_a_config_key_not_a_hardcoded_flag(snap) -> None:
    """`--streaming` baked into an engine script is not a user-facing choice.

    Emission mode is a shipped configuration (`modelctl set streaming=`), so
    an engine script must read it rather than hardcode it. Snaps whose adapter
    is commit-on-finalize only never mention --streaming at all, which is also
    fine - the failure this catches is a script that forces the flag on.
    """
    snap_dir, name, _ = snap
    for server in sorted((REPO_ROOT / snap_dir / "engines").glob("*/server")):
        script = server.read_text(encoding="utf-8")
        if "--streaming" not in script:
            continue
        assert "modelctl get streaming" in script, (
            f"{name}: engines/{server.parent.name}/server hardcodes --streaming; "
            "read the `streaming` config key instead so both modes are measurable"
        )


def test_models_declare_realtime_transcription(snap) -> None:
    """modelctl filters and reports models by capability; ours serve the realtime API."""
    snap_dir, name, _ = snap
    manifests = sorted((REPO_ROOT / snap_dir / "models").glob("*/model.yaml"))
    assert manifests, f"{name}: no model manifests"
    for path in manifests:
        manifest = yaml.safe_load(path.read_text(encoding="utf-8"))
        assert "realtime-transcription" in (manifest.get("capabilities") or []), (
            f"{name}: models/{path.parent.name} does not declare realtime-transcription"
        )


def _engine_manifests(snap_dir: str) -> dict[str, dict]:
    return {
        path.parent.name: yaml.safe_load(path.read_text(encoding="utf-8"))
        for path in sorted((REPO_ROOT / snap_dir / "engines").glob("*/engine.yaml"))
    }


def test_every_component_an_engine_needs_is_declared_and_packed(snap) -> None:
    """`use-engine` installs the components an engine's runtime and models name.

    One the recipe does not declare cannot be installed, and one no part
    organizes into is declared but empty: either way the engine is offered and
    then fails on the first user who selects it.
    """
    snap_dir, name, recipe = snap
    declared = set(recipe.get("components") or {})
    organized = {
        m.group(1)
        for part in (recipe.get("parts") or {}).values()
        for target in (part.get("organize") or {}).values()
        if (m := re.match(r"\(component/([\w-]+)\)", str(target)))
    }
    root = REPO_ROOT / snap_dir
    for engine_name, engine in _engine_manifests(snap_dir).items():
        needed = []
        runtime = root / "runtimes" / engine["runtime"] / "runtime.yaml"
        assert runtime.is_file(), f"{name}: engine {engine_name} names a missing runtime"
        needed += yaml.safe_load(runtime.read_text(encoding="utf-8")).get("components") or []
        for model in engine["model"]["options"]:
            manifest = root / "models" / model / "model.yaml"
            assert manifest.is_file(), f"{name}: engine {engine_name} offers missing model {model}"
            needed += yaml.safe_load(manifest.read_text(encoding="utf-8")).get("components") or []
        for component in needed:
            assert component in declared, f"{name}: {engine_name} needs undeclared {component}"
            assert component in organized, f"{name}: no part packs component {component}"


def test_gpu_engines_reach_the_gpu(snap) -> None:
    """A strictly confined daemon sees no GPU device nodes, and no host driver
    libraries, without the opengl plug."""
    snap_dir, name, recipe = snap
    gpu_engines = [
        engine_name
        for engine_name, engine in _engine_manifests(snap_dir).items()
        if any(d.get("type") == "gpu" for d in (engine.get("devices") or {}).get("allof") or [])
    ]
    if not gpu_engines:
        return
    _, daemon = _daemon_app(recipe)
    assert "opengl" in (daemon.get("plugs") or []), (
        f"{name}: engines {gpu_engines} need a GPU but the daemon does not plug opengl"
    )


def test_whisper_quantization_describes_the_packaged_artifact() -> None:
    """Model metadata describes disk weights, not a runtime compute policy."""
    model_dir = REPO_ROOT / "whisper-snap" / "models"
    for name in ("tiny", "base", "small"):
        manifest = yaml.safe_load((model_dir / name / "model.yaml").read_text(encoding="utf-8"))
        assert manifest["quantization"] == "float16"
        assert manifest["format"] == "CTranslate2"
        assert not any(e.startswith("MODEL_COMPUTE_TYPE") for e in manifest["environment"])


# Snaps whose adapter leaves ORT to size its own pool, so ORT also pins it
# (T65). Empty, and that is the finding rather than an oversight: every ORT
# adapter here measured faster with a small explicit pool than with ORT's own
# sizing, pinning included (parakeet ~2x, funasr 12%), so none of them pins
# and none of them may plug process-control. whisper is not ORT at all
# (CTranslate2) and never pinned either.
ORT_PINNING_SNAPS: set[str] = set()

# Adapters that cap ORT's intra-op pool, and so give up pinning. Kept as an
# explicit list because the cap is the load-bearing decision: each value was
# measured (T65), and a cap that appears here without one is how funasr
# shipped 4 threads on every machine in the first place. Anything leaving
# this set needs process-control adding to its snap. nemotron's 2 is a
# budget as much as a measurement: captions run for hours beside everything
# else, and 4 threads spun for 4.6x the CPU at the same latency. The language
# guard's 2 keeps its two windows from taking threads off the Parakeet decode
# it runs beside (inside parakeet's snap, which lacks process-control already).
THREAD_CAPPED_ADAPTERS = {
    "parakeet.py",
    "funasr.py",
    "nemotron.py",
    "indicconformer.py",
    "language_guard.py",
}


def test_pinning_daemons_plug_process_control(snap) -> None:
    """ORT can only pin its thread pool if seccomp's argument filter is lifted.

    The default snapd template allows `sched_setaffinity 0 - -` - a *literal*
    pid 0 - but glibc's pthread_setaffinity_np always passes the target's real
    tid, even when a thread pins itself. So every pin is refused with EPERM and
    the daemon logs a wall of "pthread_setaffinity_np failed ... Operation not
    permitted" on each model load, silently running unpinned. `process-control`
    drops the filter. Caught in the field on parakeet, 2026-08-24.
    """
    snap_dir, name, recipe = snap
    daemon_name, daemon = _daemon_app(recipe)
    plugs = set(daemon.get("plugs") or [])
    if snap_dir in ORT_PINNING_SNAPS:
        assert "process-control" in plugs, (
            f"{name}: daemon app {daemon_name!r} does not plug process-control, so "
            "ORT cannot pin its thread pool - seccomp refuses every "
            "sched_setaffinity with EPERM and the snap runs unpinned"
        )
    else:
        assert "process-control" not in plugs, (
            f"{name}: daemon app {daemon_name!r} plugs process-control, but this snap "
            "does not let ORT size its own pool, so nothing here ever pins - drop the "
            "plug rather than grant a broad interface (kill/setscheduler/cgroup "
            f"writes) that has no effect, or add {snap_dir!r} to ORT_PINNING_SNAPS"
        )


def test_thread_capped_adapters_are_exactly_the_declared_ones() -> None:
    """An explicit intra_op_num_threads silently disables ORT thread pinning.

    ORT sets affinity only when it sizes the pool itself - measured 2026-09-03
    on onnxruntime 1.27.0, where intra_op_num_threads 0 issued 24
    sched_setaffinity calls and both 1 and 4 issued none. So a hardcoded count
    costs pinning *and* caps the snap below the machine it was installed on
    (funasr shipped at 4 threads regardless of core count, T65).

    Asserted as an equality, not an emptiness: parakeet's perf pass added a cap
    and nothing noticed its process-control plug had gone inert. Adding or
    removing a cap now has to move this set, which is the same edit that has to
    move ORT_PINNING_SNAPS.
    """
    adapters = REPO_ROOT / "server" / "src" / "myna" / "testbed"
    offenders = set()
    for path in sorted(adapters.glob("*.py")):
        # Parse rather than grep: the string also appears in prose explaining
        # why it is not passed, and a comment must not fail the build.
        tree = ast.parse(path.read_text(encoding="utf-8"))
        for node in ast.walk(tree):
            # Both spellings: a keyword to the library that wraps ORT, and an
            # attribute set on a SessionOptions. parakeet uses the second, and
            # a kwarg-only walk read it as uncapped for a fortnight.
            values = []
            if isinstance(node, ast.Call):
                values = [kw.value for kw in node.keywords if kw.arg == "intra_op_num_threads"]
            elif isinstance(node, ast.Assign):
                values = [
                    node.value
                    for t in node.targets
                    if isinstance(t, ast.Attribute) and t.attr == "intra_op_num_threads"
                ]
            for value in values:
                # 0 means "ORT, size it yourself", which is the whole point and
                # is not always omittable: funasr_onnx defaults the argument to
                # 4, so leaving it out there caps the pool instead of freeing it.
                if isinstance(value, ast.Constant) and value.value == 0:
                    continue
                offenders.add(path.name)
    assert offenders == THREAD_CAPPED_ADAPTERS, (
        f"thread-capped adapters are {sorted(offenders)}, expected "
        f"{sorted(THREAD_CAPPED_ADAPTERS)}. A cap makes ORT skip affinity and holds "
        "the pool below the machine - pass 0 (or omit it, where the library default "
        "is already 0/None) unless the cap buys more than pinning does, and keep "
        "ORT_PINNING_SNAPS in step either way"
    )


# Every snap directory, not only the inference ones: the license text must
# reach every package we distribute, the client and the fake backend included.
ALL_SNAPS = sorted(
    p.name for p in REPO_ROOT.glob("*-snap") if (p / "snap" / "snapcraft.yaml").exists()
)

PROJECT_LICENSE = "AGPL-3.0-or-later"


@pytest.mark.parametrize("snap_dir", ALL_SNAPS)
def test_declares_the_project_license(snap_dir: str) -> None:
    """The store shows `license`, and it must match the tree's LICENSE."""
    recipe = _recipe(snap_dir)
    assert recipe.get("license") == PROJECT_LICENSE, (
        f"{snap_dir}: snapcraft.yaml declares license={recipe.get('license')!r}; "
        f"the tree is {PROJECT_LICENSE}"
    )


@pytest.mark.parametrize("snap_dir", ALL_SNAPS)
def test_ships_the_license_text(snap_dir: str) -> None:
    """AGPL section 6: a binary distribution carries the license text.

    ``dev/stage-licenses.sh`` copies LICENSE and NOTICE (the tree's, then the
    snap's own when it has one) into ``<snap>/licenses/``, and a ``licenses`` part dumps that
    directory under ``usr/share/doc/<snap>/``. The store's `license` field
    alone does not put the text in the package.
    """
    recipe = _recipe(snap_dir)
    part = (recipe.get("parts") or {}).get("licenses")
    assert part, f"{snap_dir}: no `licenses` part"
    assert part.get("plugin") == "dump", f"{snap_dir}: licenses must use the dump plugin"
    assert part.get("source") == "licenses", f"{snap_dir}: licenses must use staged licenses/"
    assert part.get("organize") == {"*": f"usr/share/doc/{recipe['name']}/"}, (
        f"{snap_dir}: licenses must land under usr/share/doc/{recipe['name']}/"
    )
    prepare = (REPO_ROOT / snap_dir / "dev" / "prepare.sh").read_text(encoding="utf-8")
    assert "dev/stage-licenses.sh" in prepare, (
        f"{snap_dir}/dev/prepare.sh does not stage licenses/ (dev/stage-licenses.sh)"
    )


def test_every_snap_carries_the_trees_notices(tmp_path: Path) -> None:
    """Third-party code in the tree (the HUD's icons, Whisper's normalisers)
    ships in the snaps, so its notices do, ahead of the snap's own."""
    (tmp_path / "NOTICE").write_text("the snap's models\n", encoding="utf-8")
    subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [REPO_ROOT / "dev" / "stage-licenses.sh", tmp_path], check=True, capture_output=True
    )
    staged = (tmp_path / "licenses" / "NOTICE").read_text(encoding="utf-8")
    tree = (REPO_ROOT / "NOTICE").read_text(encoding="utf-8")
    assert staged.startswith(tree)
    assert staged.endswith("the snap's models\n")


@pytest.mark.parametrize("snap_dir", ALL_SNAPS)
def test_adopts_the_git_version(snap_dir: str) -> None:
    """Every snap carries dev/version.sh's version, never a hardcoded one."""
    recipe = _recipe(snap_dir)
    assert "version" not in recipe, f"{snap_dir}: hardcodes version={recipe['version']!r}"
    assert recipe.get("adopt-info") == "version", f"{snap_dir}: must adopt-info from `version`"
    part = (recipe.get("parts") or {}).get("version")
    assert part == {
        "plugin": "nil",
        "source": "version",
        "parse-info": ["version.metainfo.xml"],
    }, f"{snap_dir}: the version part must parse the staged version/ directory"
    prepare = (REPO_ROOT / snap_dir / "dev" / "prepare.sh").read_text(encoding="utf-8")
    assert "dev/stage-version.sh" in prepare, (
        f"{snap_dir}/dev/prepare.sh does not stage version/ (dev/stage-version.sh)"
    )


def test_every_component_is_attributed_in_the_notice(snap) -> None:
    """Model weights ship under their own licenses (CC-BY-4.0, MIT, ...).

    Attribution travels with the snap as NOTICE, staged next to LICENSE. A
    component that NOTICE does not name is a redistribution with no
    attribution, which is exactly what CC-BY forbids.
    """
    snap_dir, name, recipe = snap
    notice_path = REPO_ROOT / snap_dir / "NOTICE"
    assert notice_path.exists(), f"{name}: no {snap_dir}/NOTICE"
    notice = notice_path.read_text(encoding="utf-8")
    for component in recipe.get("components") or {}:
        assert component in notice, f"{name}: component {component!r} is not attributed in NOTICE"


def _component_parts(recipe: dict, component: str) -> dict[str, dict]:
    marker = f"(component/{component})"
    return {
        name: part
        for name, part in (recipe.get("parts") or {}).items()
        if any(marker in str(dest) for dest in (part.get("organize") or {}).values())
    }


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_the_gpu_component_carries_no_server_code(snap_dir: str) -> None:
    """myna lives in the base venv only. A copy in gpu-nvidia made every server
    fix a new 1.5 GB component, and the copy could drift from the base's."""
    parts = _component_parts(_recipe(snap_dir), "gpu-nvidia")
    assert parts, f"{INFERENCE_SNAPS[snap_dir]}: no part organizes into gpu-nvidia"
    for name, part in parts.items():
        build = part.get("override-build", "")
        assert "myna-0.0.0" not in build, f"{name} installs the myna wheel into gpu-nvidia"
        assert "--no-deps" in build, f"{name} lets pip pull the base's dependencies in again"


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_the_gpu_engine_runs_the_venv_interpreter(snap_dir: str) -> None:
    """The server module comes from the venv, so the engine must run the venv's
    python, not whichever python3 PATH finds first."""
    server = (REPO_ROOT / snap_dir / "engines" / "nvidia-gpu" / "server").read_text(
        encoding="utf-8"
    )
    assert 'exec "$SNAP/bin/python3" -m myna.server' in server


SNAPS_WITH_A_CPU_COPY = ("whisper-snap", "parakeet-snap")


@pytest.mark.parametrize("snap_dir", SNAPS_WITH_A_CPU_COPY)
def test_the_gpu_engine_also_offers_a_cpu_copy(snap_dir: str) -> None:
    """A setup picks CPU or GPU per session through `<model>@cpu`, so the GPU
    engine's server carries both; the cpu engine has no GPU copy to add."""
    gpu = (REPO_ROOT / snap_dir / "engines" / "nvidia-gpu" / "server").read_text(encoding="utf-8")
    cpu = (REPO_ROOT / snap_dir / "engines" / "cpu" / "server").read_text(encoding="utf-8")

    assert any(c.startswith("--also-cpu") or " --also-cpu" in c for c in _commands(gpu))
    assert "--also-cpu" not in cpu


def test_the_parakeet_cpu_copy_takes_the_int8_component_when_installed() -> None:
    """The GPU engine runs the fp32 export; the CPU copy is faster and smaller
    on the int8 one. Without that component it falls back to the fp32 dir."""
    gpu = (REPO_ROOT / "parakeet-snap/engines/nvidia-gpu/server").read_text(encoding="utf-8")

    assert "model-parakeet-int8" in gpu
    assert "--cpu-model" in gpu
    assert "model-parakeet-int8" in (
        REPO_ROOT / "parakeet-snap/models/parakeet-tdt-0.6b-v3/model.yaml"
    ).read_text(encoding="utf-8")


@pytest.mark.parametrize("engine", ["cpu", "nvidia-gpu"])
def test_the_parakeet_snap_ships_its_language_detector_and_points_every_engine_at_it(
    engine: str,
) -> None:
    """A session in a language Parakeet cannot follow says so (language_guard),
    which needs the detector in the snap and the flag on each launcher."""
    launcher = (REPO_ROOT / f"parakeet-snap/engines/{engine}/server").read_text(encoding="utf-8")
    recipe = (REPO_ROOT / "parakeet-snap/snap/snapcraft.yaml").read_text(encoding="utf-8")

    assert '--language-guard-model "$SNAP/usr/share/myna/language-detector"' in launcher
    assert "usr/share/myna/language-detector/" in recipe
    assert (REPO_ROOT / "dev/language-detector/export_whisper_lid_onnx.py").is_file()


TESTBED = REPO_ROOT / "server" / "src" / "myna" / "testbed"


def _silero_adapters() -> set[str]:
    """The adapters that import faster-whisper's Silero VAD themselves, so run
    it whatever the model's batch policy says."""
    found = set()
    for path in sorted(TESTBED.rglob("*.py")):
        for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
            if (isinstance(node, ast.ImportFrom) and node.module == "faster_whisper.vad") or (
                isinstance(node, ast.Import)
                and any(a.name == "faster_whisper.vad" for a in node.names)
            ):
                module = path.parent if path.name == "__init__.py" else path.with_suffix("")
                found.add(module.name.replace("_", "-"))
    return found


def _engine_runs_silero(root: Path, engine_name: str, engine: dict) -> bool:
    server = (root / "engines" / engine_name / "server").read_text(encoding="utf-8")
    adapter = m.group(1) if (m := re.search(r"--adapter\s+(\S+)", server)) else "whisper"
    if adapter in _silero_adapters():
        return True
    if adapter != "whisper":
        return False
    models = [engine["model"]["default"], *engine["model"]["options"]]
    return any(profiles.whisper_policy(model).batch_vad_filter for model in models)


def _requirements(root: Path, part: dict) -> list[str]:
    """What a part pip-installs: its python-packages and requirement files."""
    wanted = [str(p) for p in part.get("python-packages") or []]
    build = part.get("override-build", "")
    for ref in re.findall(r"--requirement\s+\"?([^\s\"]+)", build):
        path = Path(ref.replace("$CRAFT_PROJECT_DIR", str(root)))
        wanted += [line.split("#")[0].strip() for line in path.read_text("utf-8").splitlines()]
    return wanted


def _onnxruntime_sources(root: Path, recipe: dict) -> dict[str, dict]:
    """Where the snap ships onnxruntime: "base" (the venv, unless a part prunes
    it) or the component a part installs it into, mapped to that part."""
    sources: dict[str, dict] = {}
    for part in (recipe.get("parts") or {}).values():
        build = part.get("override-build", "")
        components = [
            m.group(1)
            for dest in (part.get("organize") or {}).values()
            if (m := re.match(r"\(component/([\w-]+)\)", str(dest)))
        ]
        drop = m.group(1).split() if (m := re.search(r'PRUNE_DROP="([^"]*)"', build)) else []
        ships = any(re.match(r"onnxruntime\b", r) for r in _requirements(root, part))
        if not components and part.get("plugin") == "python":
            # The venv: myna[whisper] pulls faster-whisper, which declares it.
            ships = ships or "onnxruntime" not in drop
        if ships:
            for source in components or ["base"]:
                sources[source] = part
    return sources


def _reached_onnxruntime(root: Path, engine: dict, sources: dict[str, dict]) -> set[str]:
    runtime = yaml.safe_load(
        (root / "runtimes" / engine["runtime"] / "runtime.yaml").read_text("utf-8")
    )
    paths = [
        entry
        for env in runtime.get("environment") or []
        if env.startswith("PYTHONPATH=")
        for entry in env.removeprefix("PYTHONPATH=").split(":")
    ]
    reached = {
        c
        for c in runtime.get("components") or []
        if c in sources and f"$SNAP_COMPONENTS/{c}/site-packages" in paths
    }
    return reached | ({"base"} & set(sources))


def test_every_silero_engine_shares_one_onnxruntime(snap) -> None:
    """faster-whisper runs Silero VAD on onnxruntime, imported lazily on the
    first VAD decode. An engine that cannot reach it passes every start-up
    check and fails the first dictation - amd-npu shipped that way, with the
    base venv pruning onnxruntime and only gpu-nvidia putting it back.

    One copy, reached by every engine that needs it, and proven at build time
    by a gate that loads the VAD model, so that the next engine to need it
    reuses that copy rather than shipping another.
    """
    snap_dir, name, recipe = snap
    root = REPO_ROOT / snap_dir
    sources = _onnxruntime_sources(root, recipe)
    needy = sorted(
        engine_name
        for engine_name, engine in _engine_manifests(snap_dir).items()
        if _engine_runs_silero(root, engine_name, engine)
    )
    if not needy:
        return
    assert len(sources) == 1, f"{name}: onnxruntime ships in {sorted(sources)}, not once"
    [(source, part)] = sources.items()
    assert "get_vad_model()" in part.get("override-build", ""), (
        f"{name}: no build gate loads the VAD model from the onnxruntime in {source}"
    )
    for engine_name in needy:
        engine = _engine_manifests(snap_dir)[engine_name]
        assert _reached_onnxruntime(root, engine, sources) == {source}, (
            f"{name}: engine {engine_name} runs Silero VAD but cannot import the "
            f"onnxruntime in {source}"
        )


def test_silero_adapters_are_the_npu_one() -> None:
    """Keeps the scan above honest: it must find the adapter it was written for."""
    assert _silero_adapters() == {"amd-npu"}


# The experimental AMD NPU engine (myna-whisper only).
WHISPER = REPO_ROOT / "whisper-snap"
NPU_MODEL = "large-v3-turbo-npu"
NPU_MODEL_FILES = ["config.json", "model.q4nx", "tokenizer.json", "tokenizer_config.json"]
NPU_MODEL_REVISION = "594eecd2d80b20cbb04ef0099162335d1dd1899a"


def test_the_npu_model_component_carries_no_xclbins() -> None:
    """libwhisper_npu reads its xclbins from the runtime, never from the model
    directory, and the Hugging Face copies are not the ones it was built with
    (S7). Shipping them would put dead, mismatched kernels in the component:
    the registry pins exactly the model's own files, and download-models.sh
    installs nothing else."""
    from myna.models.registry import load

    artifact = load()[f"model-{NPU_MODEL}"]
    assert sorted(f.name for f in artifact.files) == NPU_MODEL_FILES
    assert artifact.stamp == NPU_MODEL_REVISION
    assert f"/resolve/{NPU_MODEL_REVISION}/" in (artifact.base_url or "")


def test_the_npu_model_is_its_own_component() -> None:
    manifest = yaml.safe_load(
        (WHISPER / "models" / NPU_MODEL / "model.yaml").read_text(encoding="utf-8")
    )
    assert manifest["components"] == [f"model-{NPU_MODEL}"]
    assert f"MODEL_DIR=$SNAP_COMPONENTS/model-{NPU_MODEL}" in manifest["environment"]
    assert "format" not in manifest, "q4nx is no format modelctl knows"
    organize = _recipe("whisper-snap")["parts"]["model-components"]["organize"]
    assert organize[f"model-{NPU_MODEL}/*"] == f"(component/model-{NPU_MODEL})/"


NPU_RUNTIME = WHISPER / "amd-npu-runtime"
NPU_XCLBINS = sorted(
    f"src/xclbins/Whisper-V3-Turbo-NPU2/{k}.xclbin"
    for k in ("decoder_mv", "encoder_attn", "encoder_dequant", "encoder_mm", "whisper_head")
)


def _npu_pins() -> dict[str, str]:
    lines = (NPU_RUNTIME / "pins.env").read_text(encoding="utf-8").splitlines()
    return dict(ln.split("=", 1) for ln in lines if ln and not ln.startswith("#"))


def _npu_manifest() -> dict[str, str]:
    """flm.sha256: FastFlowLM repo path -> sha256."""
    rows = [ln.split() for ln in (NPU_RUNTIME / "flm.sha256").read_text().splitlines()]
    assert all(len(r) == 2 for r in rows), "flm.sha256 is `<sha256>  <path>` per line"
    manifest = {path: sha for sha, path in rows}
    assert len(manifest) == len(rows), "flm.sha256 lists a path twice"
    return manifest


NPU_ENGINE_SOURCES = {
    "flm-dev-kit/FLM_DLL/detail/whisper_npu/whisper_npu.cpp",
    "flm-dev-kit/FLM_DLL/detail/whisper_npu/Makefile",
    "flm-dev-kit/FLM_DLL/detail/q4nx/q4_npu_eXpress.cpp",
    "flm-dev-kit/FLM_DLL/detail/q4nx/Makefile",
    "flm-dev-kit/FLM_DLL/include/models/whisper/whisper_npu.hpp",
}


def test_the_npu_runtime_inputs_are_pinned_by_sha256() -> None:
    """The engine libraries and the shim are built from these sources and run
    these xclbins, and headers that do not match the libraries link cleanly
    and corrupt memory (S3): every input is one pinned commit, each file by
    sha256, and the SDK release by sha256."""
    pins = _npu_pins()
    assert re.fullmatch(r"[0-9a-f]{40}", pins["FLM_COMMIT"]), "FastFlowLM is pinned by commit"
    assert re.fullmatch(r"[0-9a-f]{64}", pins["SDK_SHA256"])
    assert pins["SDK_ASSET"].endswith("-linux-x86_64.tar.zst")
    manifest = _npu_manifest()
    assert all(re.fullmatch(r"[0-9a-f]{64}", sha) for sha in manifest.values())
    assert set(manifest) >= NPU_ENGINE_SOURCES, "the engine libraries are built from source"
    assert not [p for p in manifest if p.endswith((".so", ".dll", ".a"))], (
        "AMD's prebuilt engine libraries are not shipped (D10)"
    )
    assert sorted(p for p in manifest if p.endswith(".xclbin")) == NPU_XCLBINS, (
        "the xclbins come from the FastFlowLM commit, versioned with the engine sources (S7)"
    )
    # Only the Whisper closure: not flm, nor its 256 MB release tarball.
    assert all(
        p.startswith(("flm-dev-kit/FLM_DLL/", "src/xclbins/")) or "/" not in p for p in manifest
    )
    assert "HRX_fastflowlm" not in (WHISPER / "snap" / "snapcraft.yaml").read_text()


def test_pin_sh_reproduces_the_pins(tmp_path: Path) -> None:
    """pin.sh rehashes every pinned path from a checkout and takes the SDK
    release that checkout pins: run on a copy of the pinned files, it changes
    nothing."""
    import subprocess

    checkout = tmp_path / "flm"
    for path in _npu_manifest():
        (checkout / path).parent.mkdir(parents=True, exist_ok=True)
        (checkout / path).write_text(f"{path}\n", encoding="utf-8")
    pins = _npu_pins()
    (checkout / "hrx-integration").mkdir()
    (checkout / "hrx-integration" / "hrx-release.env").write_text(
        f'HRX_RELEASE_REPO="{pins["SDK_REPO"]}"\nHRX_RELEASE_TAG="{pins["SDK_TAG"]}"\n'
        f'HRX_RELEASE_ASSET="{pins["SDK_ASSET"]}"\nHRX_RELEASE_SHA256="{pins["SDK_SHA256"]}"\n',
        encoding="utf-8",
    )
    git = ["git", "-C", str(checkout), "-c", "user.name=t", "-c", "user.email=t@t"]
    subprocess.run([*git, "init", "-q"], check=True)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    subprocess.run([*git, "add", "-A"], check=True)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    subprocess.run([*git, "commit", "-qm", "pins", "--no-gpg-sign"], check=True)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    commit = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [*git, "rev-parse", "HEAD"], check=True, capture_output=True, text=True
    ).stdout.strip()
    component = tmp_path / "component"
    shutil.copytree(NPU_RUNTIME, component, ignore=shutil.ignore_patterns("shim"))

    subprocess.run([str(component / "pin.sh"), str(checkout)], check=True, capture_output=True)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml

    import hashlib

    repinned = {
        path: sha
        for sha, path in (ln.split() for ln in (component / "flm.sha256").read_text().splitlines())
    }
    assert set(repinned) == set(_npu_manifest()), "pin.sh keeps exactly the pinned paths"
    assert all(
        sha == hashlib.sha256(f"{path}\n".encode()).hexdigest() for path, sha in repinned.items()
    )
    env = (component / "pins.env").read_text(encoding="utf-8")
    assert f"FLM_COMMIT={commit}\n" in env
    assert env.replace(f"FLM_COMMIT={commit}", f"FLM_COMMIT={pins['FLM_COMMIT']}") == (
        NPU_RUNTIME / "pins.env"
    ).read_text(encoding="utf-8")


def test_the_notice_names_the_pinned_runtime() -> None:
    """NOTICE states where the shipped AMD binaries come from, so a repin
    that leaves it citing the old commit or SDK release is caught."""
    pins = _npu_pins()
    notice = (WHISPER / "NOTICE").read_text(encoding="utf-8")
    commits = set(re.findall(r"\bcommit\s+([0-9a-f]{40})\b", notice))
    assert commits == {pins["FLM_COMMIT"]}, f"NOTICE cites commits that are not the pin: {commits}"
    tags = set(re.findall(r"fastflow-sdk-v[0-9a-z.]+[0-9]", notice))
    assert tags == {pins["SDK_TAG"]}, f"NOTICE cites SDK releases that are not the pin: {tags}"


def test_a_runtime_input_off_its_sha256_stops_the_build(tmp_path: Path) -> None:
    import subprocess

    mirror = tmp_path / "flm"
    for path in _npu_manifest():
        (mirror / path).parent.mkdir(parents=True, exist_ok=True)
        (mirror / path).write_text("not the pinned bytes", encoding="utf-8")
    result = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(NPU_RUNTIME / "assemble.sh"), str(tmp_path / "out"), "/dev/null"],
        env={
            "PATH": "/usr/bin:/bin",
            "AMD_NPU_FLM_URL": f"file://{mirror}",
            "AMD_NPU_SDK_URL": f"file://{tmp_path}/sdk",
        },
        capture_output=True,
        text=True,
        timeout=20,
    )
    assert result.returncode != 0
    assert "does not match its pinned sha256" in result.stderr
    assert not (tmp_path / "out").exists()


NPU_LICENSE_BINARY_SHA256 = "40f10a537b3a783a00531b2e6889b3456b3182e2dbbc3d16bfaab9cb83b87abc"
NPU_LICENSE_DIR = "share/doc/fastflowlm"


def test_the_binary_licence_is_pinned_and_installed_with_the_binaries() -> None:
    """LICENSE_BINARY.txt permits redistribution only if the licence is
    included, so it is pinned like the binaries and installed by assemble.sh."""
    assert _npu_manifest()["LICENSE_BINARY.txt"] == NPU_LICENSE_BINARY_SHA256
    assemble = (NPU_RUNTIME / "assemble.sh").read_text(encoding="utf-8")
    assert '"$flm/LICENSE_BINARY.txt"' in assemble
    for doc in ("NOTICE", "README.md"):
        text = (WHISPER / doc).read_text(encoding="utf-8")
        assert "LICENSE_BINARY.txt" in text, f"{doc} does not cite the binary licence"


_MODIFIERS = re.compile(
    r"\b(patchelf|chrpath|objcopy|strip(?!-components)|install\s+(-\w*s\b|--strip))"
)


def _npu_commands() -> list[str]:
    part = _recipe("whisper-snap")["parts"]["amd-npu-runtime"]["override-build"]
    script = (NPU_RUNTIME / "assemble.sh").read_text(encoding="utf-8")
    lines = [*part.splitlines(), *script.splitlines()]
    return [ln for ln in lines if not ln.lstrip().startswith("#")]


def test_no_tool_rewrites_the_amd_binaries() -> None:
    """The licence allows unmodified redistribution only."""
    offending = [ln for ln in _npu_commands() if _MODIFIERS.search(ln)]
    assert not offending, offending


def _shared_object(path: Path, symbol: str) -> None:
    import subprocess

    src = path.with_suffix(".c")
    src.write_text(f"int {symbol}(void) {{ return 0; }}\n", encoding="utf-8")
    subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["g++", "-shared", "-fPIC", "-x", "c", str(src), "-o", str(path), "-Wl,-rpath,$ORIGIN"],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        check=True,
    )


# A stand-in for an engine unit's Makefile: what assemble.sh hands make must
# reach the link, and the library lands where FastFlowLM's makefiles put it.
_STAND_IN_MAKEFILE = """\
all:
\tmkdir -p ../../build/lib
\techo 'int {symbol}(void) {{ return 0; }}' > ../../build/{symbol}.c
\t$(CXX) -shared -fPIC -x c ../../build/{symbol}.c -o ../../build/lib/{lib} $(HRX_RPATH)
"""


@pytest.mark.skipif(
    not all(shutil.which(tool) for tool in ("g++", "make", "zstd", "objdump", "nm")),
    reason="the assembly runs the toolchain",
)
def test_assembly_builds_the_engines_and_ships_the_pinned_bytes(tmp_path: Path) -> None:
    """Assemble from a mirror of stand-in files whose sha256 are the pins:
    the engine units are built with an $ORIGIN runpath against the SDK, the
    xclbins, licences and libhrx are shipped byte for byte (no step may alter
    an AMD file)."""
    import hashlib
    import subprocess

    def sha(path: Path) -> str:
        return hashlib.sha256(path.read_bytes()).hexdigest()

    mirror = tmp_path / "flm"
    units = {"q4nx": "libq4_npu_eXpress.so", "whisper_npu": "libwhisper_npu.so"}
    for path in _npu_manifest():
        target = mirror / path
        target.parent.mkdir(parents=True, exist_ok=True)
        unit = target.parent.name
        if target.name == "Makefile" and unit in units:
            target.write_text(
                _STAND_IN_MAKEFILE.format(symbol=unit, lib=units[unit]), encoding="utf-8"
            )
        else:
            target.write_text(f"stand-in for {path}\n", encoding="utf-8")
    component = tmp_path / "component"
    shutil.copytree(NPU_RUNTIME, component, ignore=shutil.ignore_patterns("shim"))
    pins = {path: sha(mirror / path) for path in _npu_manifest()}
    (component / "flm.sha256").write_text(
        "".join(f"{digest}  {path}\n" for path, digest in pins.items()), encoding="utf-8"
    )

    sdk = tmp_path / "src" / "fastflow-sdk"
    (sdk / "lib").mkdir(parents=True)
    (sdk / "include" / "hrx").mkdir(parents=True)
    _shared_object(sdk / "lib" / "libhrx.so.0.1.0", "hrx")
    (sdk / "licenses").mkdir()
    for name in ("hrx-LICENSE", "fastflow-sdk-LICENSE"):
        (sdk / "licenses" / name).write_text(name, encoding="utf-8")
    asset = tmp_path / "sdk" / "asset.tar.zst"
    asset.parent.mkdir()
    subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["tar", "-C", str(sdk.parent), "-I", "zstd -q", "-cf", str(asset), sdk.name],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        check=True,
    )
    pins_env = (component / "pins.env").read_text(encoding="utf-8")
    pins_env = re.sub(r"^SDK_ASSET=.*$", "SDK_ASSET=asset.tar.zst", pins_env, flags=re.M)
    pins_env = re.sub(r"^SDK_SHA256=.*$", f"SDK_SHA256={sha(asset)}", pins_env, flags=re.M)
    (component / "pins.env").write_text(pins_env, encoding="utf-8")

    shim = component / "shim"
    shim.mkdir()
    build = shim / "build.sh"
    build.write_text(
        '#!/bin/bash\nset -e\nmkdir -p "$OUT"\n'
        'echo "int mnw_create(void) { return 0; }" > "$OUT/s.c"\n'
        'g++ -shared -fPIC -x c "$OUT/s.c" -o "$OUT/libmyna_npu_whisper.so" -Wl,-rpath,\'$ORIGIN\'\n',
        encoding="utf-8",
    )
    build.chmod(0o755)
    gomp = tmp_path / "libgomp.so.1"
    _shared_object(gomp, "omp")

    out = tmp_path / "out"
    result = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(component / "assemble.sh"), str(out), str(gomp)],
        env={
            **os.environ,
            "CXX": "g++",
            "AMD_NPU_FLM_URL": f"file://{mirror}",
            "AMD_NPU_SDK_URL": f"file://{asset.parent}",
        },
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert result.returncode == 0, result.stderr

    for lib in units.values():
        runpath = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            ["objdump", "-p", str(out / "lib" / lib)],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        assert re.search(r"RUNPATH\s+\$ORIGIN\n", runpath), f"{lib}: {runpath}"
    shipped = {
        "LICENSE_BINARY.txt": out / NPU_LICENSE_DIR / "LICENSE_BINARY.txt",
        "LICENSE_RUNTIME.txt": out / NPU_LICENSE_DIR / "LICENSE_RUNTIME.txt",
        "README.md": out / NPU_LICENSE_DIR / "README.md",
    }
    for xclbin in NPU_XCLBINS:
        shipped[xclbin] = out / "xclbins" / "Whisper-V3-Turbo-NPU2" / Path(xclbin).name
    for path, installed in shipped.items():
        assert sha(installed) == pins[path], f"{path} was modified by the assembly"
    assert sha(out / "lib" / "libhrx.so.0") == sha(sdk / "lib" / "libhrx.so.0.1.0")
    for name in ("hrx-LICENSE", "fastflow-sdk-LICENSE"):
        assert (out / "share" / "doc" / "fastflow-sdk" / name).is_file()


def test_the_npu_runtime_component_is_built_from_the_pins() -> None:
    """One part assembles the component, the shim from source among it, and
    libgomp (libwhisper_npu needs it; core24 lacks it) from the archive."""
    recipe = _recipe("whisper-snap")
    [(name, part)] = _component_parts(recipe, "amd-npu-runtime").items()
    assert part["source"] == "amd-npu-runtime"
    assert part["stage-packages"] == [{"on amd64": ["libgomp1"]}], (
        "the AVX-512 engine is amd64 only: arm64 builds nothing here"
    )
    assert "./assemble.sh" in part["override-build"]
    assert part["prime"] == ["-*"], f"{name} leaks the runtime into the base snap"
    assert "amd-npu-runtime" in recipe["components"]
    prepare = (WHISPER / "dev" / "prepare.sh").read_text(encoding="utf-8")
    assert "server/native/amd_npu_whisper" in prepare, "the shim source is not staged for the part"
    runtime = yaml.safe_load(
        (WHISPER / "runtimes" / "amd-npu-whisper" / "runtime.yaml").read_text(encoding="utf-8")
    )
    assert runtime["components"] == ["amd-npu-runtime"]
    assert runtime["environment"] == ["AMD_NPU_RUNTIME=$SNAP_COMPONENTS/amd-npu-runtime"], (
        "the libraries find each other by $ORIGIN; nothing here may preload or reorder them"
    )
    assemble = (NPU_RUNTIME / "assemble.sh").read_text(encoding="utf-8")
    for installed in [
        '"$out/lib/"',
        '"$out/lib/libhrx.so.0"',
        '"$out/lib/libgomp.so.1"',
        "xclbins/Whisper-V3-Turbo-NPU2",
    ]:
        assert installed in assemble


AMD = 0x1022
XDNA2 = 0x17F0


def test_the_npu_engine_is_auto_selectable_and_matched_by_pci_id() -> None:
    """modelctl's `type: npu` wants PCI class 0x12xx and XDNA is 0x1180, so the
    engine matches the device id with no type."""
    engine = _engine_manifests("whisper-snap")["amd-npu"]
    assert not engine.get("experimental")
    npu = [d for d in engine["devices"]["allof"] if d.get("bus") == "pci"]
    assert npu == [
        {"bus": "pci", "vendor-id": AMD, "device-id": XDNA2, "snap-connections": ["accel"]}
    ]
    assert {"type": "cpu", "architecture": "amd64"} in engine["devices"]["allof"]
    assert engine["runtime"] == "amd-npu-whisper"
    assert engine["model"] == {"default": NPU_MODEL, "options": [NPU_MODEL]}, (
        "the NPU runs only its own conversion; the CTranslate2 weights cannot load"
    )


def test_the_npu_engine_needs_no_process_control() -> None:
    """A root daemon passes libhrx's MAP_LOCKED maps with CAP_IPC_LOCK, which
    every snap has (S4, lab-s3); process-control would also reach the cpu and
    GPU engines, and #55 needed it only to raise memlock for flm."""
    recipe = _recipe("whisper-snap")
    plugs = {
        plug
        for owner in [*(recipe.get("apps") or {}).values(), *(recipe.get("hooks") or {}).values()]
        for plug in owner.get("plugs") or []
    }
    assert "process-control" not in plugs | set(recipe.get("plugs") or {})
    for engine in _engine_manifests("whisper-snap").values():
        for device in (engine["devices"].get("allof") or []) + (
            engine["devices"].get("anyof") or []
        ):
            assert "process-control" not in (device.get("snap-connections") or [])


def test_the_daemon_reaches_the_npu() -> None:
    """/dev/accel/accel* is granted by snapd's accel interface, which
    auto-connects and exists from snapd 2.71."""
    recipe = _recipe("whisper-snap")
    _, daemon = _daemon_app(recipe)
    assert "accel" in daemon["plugs"]
    [snapd] = [a for a in recipe["assumes"] if a.startswith("snapd")]
    assert tuple(int(n) for n in snapd.removeprefix("snapd").split(".")) >= (2, 71)


def test_the_npu_engine_runs_myna_server_in_process() -> None:
    """D2: Myna's own server drives the NPU through the shim; no FastFlowLM
    server beside it, no memlock raise, no preloaded workaround."""
    path = WHISPER / "engines" / "amd-npu" / "server"
    [command] = _server_execs(path)
    assert command.startswith('exec "$SNAP/bin/python3" -m myna.server ')
    for flag in [
        "--adapter amd-npu",
        '--model "${MODEL_DIR:?',
        '--npu-runtime "${AMD_NPU_RUNTIME:?',
        "--idle-action unload",
    ]:
        assert flag in command, f"engines/amd-npu/server: no {flag}"
    script = path.read_text(encoding="utf-8")
    for banned in ["flm", "ulimit", "LD_PRELOAD", "wait -n"]:
        assert banned not in script, f"engines/amd-npu/server: {banned}"


# The hooks that re-select an installed snap's engine. On amd-npu they ask the
# NPU probe: modelctl cannot see the driver or firmware, and old firmware
# transcribes garbage without an error (V5). The NPU probe runs a
# transcription, so no hook asks it about any other engine.
NPU_HOOKS = [RESELECT_HOOK, "post-refresh"]
ON_NPU = '{"engine": "amd-npu"}'


@pytest.mark.parametrize("hook", NPU_HOOKS)
def test_a_usable_npu_keeps_the_npu_engine(tmp_path: Path, hook: str) -> None:
    """The working engine is left alone."""
    result, ran = _run_reselect_hook("whisper-snap", tmp_path, status=ON_NPU, npu=True, hook=hook)
    assert result.returncode == 0, result.stderr
    assert "npu_probe" in ran, ran
    assert not any(c.startswith("use-engine") and "--fix" not in c for c in ran), ran


@pytest.mark.parametrize("hook", NPU_HOOKS)
@pytest.mark.parametrize("gpu", [True, False])
def test_an_unusable_npu_falls_back_like_a_fresh_install(
    tmp_path: Path, hook: str, gpu: bool
) -> None:
    """An NPU-only model has no CPU fallback inside the engine: every dictation
    would fail, or transcribe garbage on old firmware."""
    result, ran = _run_reselect_hook(
        "whisper-snap", tmp_path, status=ON_NPU, npu_present=True, gpu=gpu, hook=hook
    )
    assert result.returncode == 0, result.stderr
    expected = "use-engine nvidia-gpu --assume-yes" if gpu else "use-engine cpu --assume-yes"
    assert any(c.startswith(expected) for c in ran), ran
    assert not any("--fix" in c for c in ran), ran


@pytest.mark.parametrize("hook", NPU_HOOKS)
def test_the_npu_probe_runs_only_for_the_npu_engine(tmp_path: Path, hook: str) -> None:
    result, ran = _run_reselect_hook(
        "whisper-snap", tmp_path, status='{"engine": "cpu"}', hook=hook
    )
    assert result.returncode == 0, result.stderr
    assert "npu_probe" not in ran, ran


def test_a_refresh_still_fixes_the_engine_off_the_npu(tmp_path: Path) -> None:
    result, ran = _run_reselect_hook(
        "whisper-snap", tmp_path, status='{"engine": "cpu"}', hook="post-refresh"
    )
    assert result.returncode == 0, result.stderr
    assert any(c.startswith("use-engine --fix") for c in ran), ran


@pytest.mark.parametrize("hook", NPU_HOOKS)
def test_the_hooks_that_probe_the_npu_reach_it(hook: str) -> None:
    plugs = (_recipe("whisper-snap")["hooks"][hook]).get("plugs") or []
    assert "accel" in plugs, f"{hook} runs the NPU probe without /dev/accel"


# What Charles' sideload over the NPU snap installed: weights for both engines,
# but not the cpu engine's default (base), which only the store has.
SIDELOAD = ("model-tiny", "amd-npu-runtime", "model-large-v3-turbo-npu")
NPU_ONLY = ("amd-npu-runtime", "model-large-v3-turbo-npu")


def _seeded_before_cpu(ran: list[str], model: str) -> bool:
    cpu = next(i for i, c in enumerate(ran) if c.startswith("use-engine cpu"))
    return f"snapctl set cache.active-model={model}" in ran[:cpu]


@pytest.mark.parametrize("hook", NPU_HOOKS)
def test_leaving_the_npu_keeps_an_installed_cpu_model(tmp_path: Path, hook: str) -> None:
    """Without a seeded model, `use-engine cpu` asks the store for base: a
    sideload's post-refresh failed on it and snapd rolled the refresh back."""
    result, ran = _run_reselect_hook(
        "whisper-snap", tmp_path, status=ON_NPU, gpu=False, hook=hook, components=SIDELOAD
    )
    assert result.returncode == 0, result.stderr
    assert _seeded_before_cpu(ran, "tiny"), ran


@pytest.mark.parametrize("hook", NPU_HOOKS)
def test_leaving_the_npu_without_a_cpu_model_defers(tmp_path: Path, hook: str) -> None:
    result, ran = _run_reselect_hook(
        "whisper-snap", tmp_path, status=ON_NPU, gpu=False, hook=hook, components=NPU_ONLY
    )
    assert result.returncode == 0, result.stderr
    assert not any(c.startswith("use-engine cpu") for c in ran), ran


@pytest.mark.parametrize("hook", NPU_HOOKS)
def test_a_gpu_engine_the_store_cannot_supply_falls_back_to_cpu(tmp_path: Path, hook: str) -> None:
    """--auto picks nvidia-gpu, whose components a sideload cannot fetch."""
    result, ran = _run_reselect_hook(
        "whisper-snap", tmp_path, status=ON_NPU, hook=hook, components=SIDELOAD, auto_rc=1
    )
    assert result.returncode == 0, result.stderr
    assert _seeded_before_cpu(ran, "tiny"), ran


# Every snap this tree ships, the fake backend (a test double) aside.
SHIPPED_SNAPS = sorted(
    p.parent.parent.name.removesuffix("-snap")
    for p in REPO_ROOT.glob("*-snap/snap/snapcraft.yaml")
    if p.parent.parent.name != "fake-snap"
)


def _publish_matrix() -> dict:
    workflow = yaml.safe_load((REPO_ROOT / ".github/workflows/snaps.yml").read_text())
    return workflow["jobs"]["build"]["strategy"]["matrix"]


def test_ci_publishes_every_snap() -> None:
    """The diarization snap merged without a publish job: a push released
    every snap but it."""
    assert sorted(_publish_matrix()["snap"]) == SHIPPED_SNAPS


@pytest.mark.parametrize(
    "snap", [e["snap"] for e in _publish_matrix()["include"] if e.get("reuse")]
)
def test_a_reusable_snap_names_its_inputs(snap: str) -> None:
    result = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [sys.executable, "-I", str(REPO_ROOT / "dev/snap-inputs.py"), snap],
        capture_output=True,
        text=True,
    )
    assert result.returncode == 0, result.stderr


def _repo_paths_a_snap_runs(snap: str) -> set[str]:
    """What its recipe and staging scripts read from the repository, the
    scripts they call included."""
    snap_dir = f"{snap}-snap"
    sources = [f"{snap_dir}/snap/snapcraft.yaml", f"{snap_dir}/dev/prepare.sh"]
    refs: set[str] = set()
    seen: set[str] = set()
    while sources:
        source = sources.pop()
        if source in seen or not (REPO_ROOT / source).is_file():
            continue
        seen.add(source)
        text = (REPO_ROOT / source).read_text()
        for pattern, prefix in (
            (r"\$\{?repo_root\}?/([\w./-]+)", ""),
            (r"\$\{?CRAFT_PROJECT_DIR\}?/([\w./-]+)", f"{snap_dir}/"),
        ):
            for match in re.findall(pattern, text):
                path = prefix + match.rstrip("/.")
                if "/" in path and not match.endswith("/") and (REPO_ROOT / path).exists():
                    refs.add(path)
                    if path.endswith((".sh", ".py")):
                        sources.append(path)
    return {r for r in refs if not r.startswith(".")}


@pytest.mark.parametrize(
    "snap", [e["snap"] for e in _publish_matrix()["include"] if e.get("reuse")]
)
def test_a_reusable_snap_digests_every_repository_file_its_recipe_runs(snap: str) -> None:
    """snaps.yml reuses the store's revision while the digest holds: a script
    outside it can change without a rebuild."""
    spec = importlib.util.spec_from_file_location("snap_inputs", REPO_ROOT / "dev/snap-inputs.py")
    assert spec
    assert spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    inputs = module.inputs(snap)
    missed = sorted(
        ref
        for ref in _repo_paths_a_snap_runs(snap)
        if not any(ref == p or ref.startswith(p + "/") for p in inputs)
    )
    assert not missed, f"dev/snap-inputs.py leaves out {missed} for {snap}"


def _snap_inputs_module():
    spec = importlib.util.spec_from_file_location("snap_inputs", REPO_ROOT / "dev/snap-inputs.py")
    assert spec
    assert spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _digested(snap: str) -> set[str]:
    module = _snap_inputs_module()
    argv = [
        "git",
        "-C",
        str(REPO_ROOT),
        "ls-files",
        "--",
        *module.inputs(snap),
        *module.excluded(snap),
    ]
    listing = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        argv,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    return set(listing.split())


def test_the_pill_and_the_captions_window_stay_off_the_vulkan_renderer() -> None:
    """GTK's Vulkan renderer probes /etc/vulkan, which the profile denies, and
    lavapipe's worker threads crashed the pill, dropping the X11 clipboard it
    owns. The captions window draws with Cairo, the pill's GL ribbon with GL."""
    recipe = (REPO_ROOT / "myna-snap/snap/snapcraft.yaml").read_text()
    for app, renderer in (("hud", "ngl"), ("captions", "cairo")):
        block = re.search(rf"^  {app}:\n(.*?)(?=^  \S)", recipe, re.S | re.M)
        assert block, app
        assert f"GSK_RENDERER: {renderer}" in block.group(1), app


def test_the_myna_snap_digest_covers_what_it_builds_and_not_its_tests() -> None:
    files = _digested("myna")
    recipe = (REPO_ROOT / "myna-snap/snap/snapcraft.yaml").read_text()
    build = re.search(r"cargo build --release --locked --bins((?: -p myna-[a-z]+)+)", recipe)
    assert build, "the snap builds its programs in one cargo build"
    installed = re.findall(r"-p (myna-[a-z]+)", build.group(1))
    assert sorted(installed) == sorted(_snap_inputs_module().MYNA_PROGRAMS)
    for program in installed:
        assert f"client/{program}/Cargo.toml" in files
        assert any(f.startswith(f"client/{program}/src/") for f in files)
    assert "client/Cargo.lock" in files
    assert "client/myna-config/Cargo.toml" in files, "a member's manifest shapes the lock"
    assert not any(f.startswith("client/myna-config/src/") for f in files)
    assert any(f.startswith("client/myna-settings/tests/fixtures/") for f in files)
    assert not any("/tests/" in f for f in files if f.startswith("client/myna-core/"))
    assert not any(f.endswith(".md") for f in files if f.startswith("client/"))
    assert not any(f.startswith("server/") for f in files)


@pytest.mark.parametrize(
    ("given", "bus"),
    [
        (None, "unix:path=/run/user/1234/bus"),
        ("unix:path=/elsewhere/bus", "unix:path=/elsewhere/bus"),
    ],
)
def test_the_toggle_app_finds_the_session_bus_snapd_scoped_away(
    tmp_path: Path, given: str | None, bus: str
) -> None:
    """XDG_RUNTIME_DIR is /run/user/UID/snap.myna there, so zbus' default is wrong."""
    (tmp_path / "bin").mkdir()
    fake = tmp_path / "bin/myna"
    fake.write_text('#!/bin/sh\necho "$DBUS_SESSION_BUS_ADDRESS $*"\n')
    fake.chmod(0o755)
    env = {"PATH": "/usr/bin:/bin", "SNAP": str(tmp_path), "SNAP_UID": "1234"}
    if given:
        env["DBUS_SESSION_BUS_ADDRESS"] = given
    wrapper = REPO_ROOT / "myna-snap/scripts/myna-toggle"
    out = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(wrapper), "--extra"], capture_output=True, text=True, env=env, check=True
    ).stdout
    assert out.strip() == f"{bus} toggle --extra"
    recipe = (REPO_ROOT / "myna-snap/snap/snapcraft.yaml").read_text()
    assert "command: bin/myna-toggle" in recipe
    assert '"myna-toggle": bin/myna-toggle' in recipe


@pytest.mark.parametrize("snap", SHIPPED_SNAPS)
def test_rust_snaps_build_the_locked_dependencies(snap: str) -> None:
    recipe = (REPO_ROOT / f"{snap}-snap/snap/snapcraft.yaml").read_text()
    installs = [line for line in recipe.splitlines() if line.strip().startswith("cargo install")]
    assert all("--locked" in line for line in installs), installs


def test_the_whisper_snap_ships_no_pyav_and_faster_whisper_imports_without_it(
    tmp_path, monkeypatch
) -> None:
    """faster-whisper imports PyAV at module scope for decode_audio(), which
    the server never calls (it is handed PCM). PyAV and its bundled FFmpeg are
    102 MB: the build drops both and makes the import optional, and the gate
    proves the snap still starts without them."""
    build = _recipe("whisper-snap")["parts"]["server-app"]["override-build"]
    drop = re.search(r'PRUNE_DROP="([^"]*)"', build)
    assert drop
    assert {"av", "av.libs"} <= set(drop.group(1).split())
    sed = re.search(r"sed -i '([^']+)' \"\$audio\"", build)
    assert sed, "the build no longer makes faster_whisper's import of av optional"
    upstream = tmp_path / "audio.py"
    upstream.write_text("import av\n\n\ndef decode_audio():\n    return av.open\n")
    subprocess.run(["sed", "-i", sed.group(1), str(upstream)], check=True)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml
    monkeypatch.setitem(sys.modules, "av", None)
    spec = importlib.util.spec_from_file_location("patched_audio", upstream)
    assert spec
    assert spec.loader
    patched = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(patched)
    assert patched.av is None


def test_the_parakeet_int8_encoder_is_externalized_after_the_install() -> None:
    """The snap ships the encoder's weights as a file beside its graph, so the
    server maps them instead of holding a second private copy (about 380 MB of
    anonymous memory). The step must follow the install, which links the
    pinned bytes, and leave the cache alone."""
    script = (REPO_ROOT / "parakeet-snap" / "dev" / "download-models.sh").read_text(
        encoding="utf-8"
    )
    install = script.index(
        '"$models" install --link --dest "$snap_dir/components" model-parakeet-int8'
    )
    step = script.index("dev/parakeet/externalize_encoder.py")
    assert install < step
    assert 'components/model-parakeet-int8"' in script[step:].splitlines()[0]


def _idle_sets(ran: list[str]) -> list[str]:
    return [c for c in ran if c.startswith("set --package sleep-idle-seconds")]


@pytest.mark.parametrize("snap_dir", sorted(INFERENCE_SNAPS))
def test_a_refresh_moves_the_old_idle_default_to_none(snap_dir: str, tmp_path: Path) -> None:
    """Installs before the models stayed loaded still hold the 300 an install hook set."""
    result, ran = _run_reselect_hook(
        snap_dir, tmp_path, status='{"engine": "cpu"}', hook="post-refresh", idle="300"
    )
    assert result.returncode == 0, result.stderr
    assert _idle_sets(ran) == ["set --package sleep-idle-seconds=0 --assume-yes"], ran
    assert (tmp_path / "idle-default-migrated").exists()


@pytest.mark.parametrize("snap_dir", sorted(INFERENCE_SNAPS))
@pytest.mark.parametrize(("engine", "idle"), [("cpu", "450"), ("cpu", "0"), ("nvidia-gpu", "300")])
def test_a_refresh_keeps_a_chosen_idle_time_and_the_cuda_timer(
    snap_dir: str, tmp_path: Path, engine: str, idle: str
) -> None:
    result, ran = _run_reselect_hook(
        snap_dir, tmp_path, status=f'{{"engine": "{engine}"}}', hook="post-refresh", idle=idle
    )
    assert result.returncode == 0, result.stderr
    assert _idle_sets(ran) == [], ran
    assert (tmp_path / "idle-default-migrated").exists()


@pytest.mark.parametrize("snap_dir", sorted(INFERENCE_SNAPS))
@pytest.mark.parametrize(("engine", "seeded"), [("cpu", "0"), ("nvidia-gpu", "CUDA")])
def test_a_refresh_seeds_the_idle_key_where_it_is_missing(
    snap_dir: str, tmp_path: Path, engine: str, seeded: str
) -> None:
    """Settings lists only keys that are set: installs since the default changed
    never set this one, so their Model Settings had no row."""
    result, ran = _run_reselect_hook(
        snap_dir, tmp_path, status=f'{{"engine": "{engine}"}}', hook="post-refresh"
    )
    assert result.returncode == 0, result.stderr
    [call] = _idle_sets(ran)
    if seeded == "CUDA":
        assert re.fullmatch(r"set --package sleep-idle-seconds=[1-9]\d* --assume-yes", call), ran
    else:
        assert call == "set --package sleep-idle-seconds=0 --assume-yes", ran


@pytest.mark.parametrize("snap_dir", sorted(INFERENCE_SNAPS))
def test_the_idle_migration_runs_once(snap_dir: str, tmp_path: Path) -> None:
    """A 300 the user sets after the migration is theirs."""
    result, ran = _run_reselect_hook(
        snap_dir,
        tmp_path,
        status='{"engine": "cpu"}',
        hook="post-refresh",
        idle="300",
        migrated=True,
    )
    assert result.returncode == 0, result.stderr
    assert _idle_sets(ran) == [], ran


@pytest.mark.parametrize(
    "snap_dir", ["parakeet-snap", "nemotron-snap", "funasr-snap", "indicconformer-snap"]
)
def test_install_sets_the_idle_row_to_none_and_marks_it_migrated(
    snap_dir: str, tmp_path: Path
) -> None:
    """The row only shows for a key that is set."""
    ran = _run_install_hook(snap_dir, tmp_path, components=[])
    assert "modelctl set --package sleep-idle-seconds=0 --assume-yes" in ran, ran
    assert (tmp_path / "idle-default-migrated").exists()


@pytest.mark.parametrize("snap_dir", MULTI_ENGINE_SNAPS)
def test_every_engine_declares_the_idle_key(snap_dir: str) -> None:
    """Settings hides a key the active engine does not declare while another
    engine does: Parakeet's cpu engine lost its "Unload when idle" row so."""
    paths = (REPO_ROOT / snap_dir / "engines").glob("*/engine.yaml")
    declared = {
        p.parent.name: yaml.safe_load(p.read_text()).get("configurations") or {} for p in paths
    }
    missing = sorted(e for e, keys in declared.items() if "sleep-idle-seconds" not in keys)
    assert not missing or len(missing) == len(declared), f"{snap_dir}: {missing} lack the key"
