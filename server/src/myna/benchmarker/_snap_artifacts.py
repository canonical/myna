"""Packed snap metadata, artifact resolution and command probes."""

from __future__ import annotations

import glob
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import time
from pathlib import Path
from typing import TYPE_CHECKING, Any, TypedDict

import yaml

if TYPE_CHECKING:
    from myna.benchmarker.machine import Machine


class TargetUnavailable(Exception):
    """This target's artefacts are missing; the others can still run."""


def wait_for_socket(path: Path, timeout: float = 120.0) -> bool:
    """Poll until the snap has bound the UDS (the file appears), or timeout.

    The server creates the socket file only once it is listening, so its
    existence is a sufficient readiness signal - and unlike a bare connect()
    probe it does not trip the websockets server's "invalid HTTP request"
    handshake handler (a zero-byte connect-and-close looks like a broken client).
    A short settle covers the gap between bind and the accept loop being ready.
    """
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            time.sleep(0.1)
            return True
        time.sleep(0.2)
    return False


def _run(cmd: list[str]) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(cmd, check=True)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml


def _capture(cmd: list[str], timeout: float = 30.0) -> subprocess.CompletedProcess[str]:
    """Run a probe and never raise: a missing tool is an answer, not a crash.

    Everything that goes through here is asking the machine a question it is
    allowed to decline - which models an engine offers, whether a config key
    exists, what the daemon's PID is. A snap CLI that is not installed, or a
    systemctl that is not there, has to read as "no answer" so the caller can
    fall back, rather than taking the sweep down from inside a probe.
    """
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, check=False)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    except (OSError, subprocess.SubprocessError) as exc:
        return subprocess.CompletedProcess(cmd, 1, stdout="", stderr=str(exc))


# Source-tree targets
# ---------------------------------------------------------------------------


def _download(snap: str, channel: str, components: list[str], into: Path) -> list[str]:
    """The snap and ``components`` as ``channel`` serves them, with assertions."""
    shutil.rmtree(into, ignore_errors=True)
    into.mkdir(parents=True)
    _run(
        [
            "snap",
            "download",
            f"--channel={channel}",
            f"--target-directory={into}",
            "+".join([snap, *components]),
        ]
    )
    return sorted(str(p) for p in into.iterdir() if p.suffix in (".snap", ".comp"))


def _resolve_files(patterns: list[str], root: Path, snap: str) -> list[str]:
    """The artefacts to sideload, from a target's ``files:``.

    Every entry is a glob, so a config can name
    ``whisper-snap/myna-whisper_*.snap`` and keep working across a version bump.
    That is what the old ``dir:`` form existed to do, back when it was also the
    only way ``plan`` could read a target's axes; the snap answers for those
    itself now (see ``snap_metadata``), so a glob is all that was left of it and
    one config dialect serves an in-tree sweep and a tester's copied artefacts
    alike.

    A pattern that matches nothing is the target not being built yet rather than
    a broken config, so it reads as unavailable: ``plan`` collects it and ``run``
    skips that target and carries on. Exactly one ``.snap`` must survive the
    expansion - zero installs nothing, and two are the two packed revisions a
    branch switch leaves behind, where picking either silently benchmarks a
    build nobody asked for.
    """
    resolved: list[str] = []
    for pattern in patterns:
        joined = pattern if os.path.isabs(pattern) else str(root / pattern)
        matches = sorted(glob.glob(joined))
        if not matches:
            raise TargetUnavailable(f"{snap}: nothing matches {pattern!r} - pack it first")
        resolved.extend(matches)
    files = list(dict.fromkeys(resolved))
    packed = [f for f in files if f.endswith(".snap")]
    if len(packed) != 1:
        raise TargetUnavailable(
            f"{snap}: files: must resolve to exactly one .snap, got "
            f"{[Path(f).name for f in packed]}"
        )
    return files


class EngineInfo(TypedDict):
    models: list[str]
    configurations: dict[str, Any]
    devices: dict[str, Any]


class ArtifactFile(TypedDict):
    file: str
    sha3_384: str | None
    size: int | None


class InstalledComponent(TypedDict):
    version: str
    revision: str


class Installed(TypedDict):
    snap: str
    version: str | None
    revision: str | None
    components: dict[str, InstalledComponent] | None
    files: list[ArtifactFile]


def _artifact_file(path: Path) -> ArtifactFile:
    """Name, size and sha3-384 of one sideloaded file: the digest snapd uses."""
    digest = hashlib.sha3_384()
    try:
        with path.open("rb") as fp:
            while chunk := fp.read(1 << 20):
                digest.update(chunk)
        return {"file": path.name, "sha3_384": digest.hexdigest(), "size": path.stat().st_size}
    except OSError:
        return {"file": path.name, "sha3_384": None, "size": None}


def _snap_list_row(listing: str, snap: str) -> tuple[str | None, str | None]:
    """(version, revision) from ``snap list <snap>``."""
    for line in listing.splitlines()[1:]:
        parts = line.split()
        if len(parts) >= 3 and parts[0] == snap:
            return parts[1], parts[2]
    return None, None


def _installed_components(info: str) -> dict[str, InstalledComponent]:
    """Installed components from ``snap info``'s ``components:`` block.

    Rows read ``+<name>: <version> <date> (<revision>) <size> <notes>``; one
    that is only available has ``--`` for all of them and is left out.
    """
    found: dict[str, InstalledComponent] = {}
    in_block = False
    for line in info.splitlines():
        if line.startswith("components:"):
            in_block = True
            continue
        if in_block and not line.startswith(" "):
            break
        if not in_block:
            continue
        name, _, rest = line.strip().partition(":")
        parts = rest.split()
        if len(parts) >= 3 and parts[2].startswith("("):
            found[name.lstrip("+")] = {"version": parts[0], "revision": parts[2].strip("()")}
    return found


class SnapMetadata(TypedDict, total=False):
    engines: dict[str, EngineInfo]
    cli: str | None
    streaming: bool | None


def _engine_manifests(engines_dir: Path) -> dict[str, EngineInfo]:
    """``{engine: {"models": [...], "configurations": {...}}}`` from engine.yaml."""
    if not engines_dir.is_dir():
        return {}
    out: dict[str, EngineInfo] = {}
    for entry in sorted(p for p in engines_dir.iterdir() if p.is_dir()):
        manifest = entry / "engine.yaml"
        if not manifest.exists():
            continue
        parsed = yaml.safe_load(manifest.read_text(encoding="utf-8")) or {}
        out[parsed.get("name") or entry.name] = {
            "models": list((parsed.get("model") or {}).get("options") or []),
            "configurations": dict(parsed.get("configurations") or {}),
            "devices": dict(parsed.get("devices") or {}),
        }
    return out


def engine_blocked_here(devices: dict[str, Any], machine: Machine) -> str | None:
    """Why this engine cannot run on this machine, or None if it might.

    Deliberately one-sided. It answers for the single requirement that actually
    varies between the machines we benchmark on - a GPU engine on a box with no
    GPU - and nothing else. modelctl owns real device matching (``lscompute``
    scores every clause against detected hardware); a second implementation here
    would be one more thing to keep in step, and a wrong "cannot run" is worse
    than a wasted install because it silently drops a row. So anything this
    cannot be sure about runs.

    Only ``allof`` clauses are requirements; an ``anyof`` clause is by
    definition one of several ways to qualify, so it never blocks.

    Knowing this before installing is the difference between a target that is
    skipped and one that is *reported broken* after sideloading several GB to
    find out - which is what a GPU-only snap in the config used to cost a
    CPU-only machine, and why they were commented out instead.
    """
    required = list((devices or {}).get("allof") or [])
    if any(clause.get("type") == "gpu" for clause in required) and not machine.get("gpu"):
        return "needs a GPU; none detected here"
    return None


_SNAP_METADATA: dict[str, SnapMetadata] = {}


def snap_metadata(snap_file: Path) -> SnapMetadata:
    """``{"engines": ..., "cli": ..., "streaming": ...}`` read out of a packed snap.

    Every axis but the corpus is a property of the artefact, so this is where
    ``plan`` gets them: the .snap carries ``engines/*/engine.yaml``,
    ``meta/snap.yaml`` and ``meta/hooks/install``, which between them name the
    engines, the models each offers, the knobs each declares, the CLI app and
    whether there is an emission-mode toggle at all. Reading them is what lets
    one config dialect serve both an in-tree sweep and a tester's copied
    artefacts: before it there was a second, source-tree-only form of a target,
    and a config naming a knob the snap does not have first showed up as a dead
    cell hours into the sweep.

    ``{}`` when the file cannot be read (no squashfs-tools, or a placeholder
    used by a test). Every caller treats that as "ask the snap once it is
    installed".
    """
    key = str(snap_file)
    if key in _SNAP_METADATA:
        return _SNAP_METADATA[key]
    meta: SnapMetadata = {}
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / "snap"
        extracted = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            ["unsquashfs", "-q", "-n", "-f", "-d", str(root), str(snap_file), "engines", "meta"],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
            capture_output=True,
            text=True,
            check=False,
        )
        if extracted.returncode == 0 and root.is_dir():
            hook = root / "meta" / "hooks" / "install"
            meta = {
                "engines": _engine_manifests(root / "engines"),
                "cli": _snap_yaml_command(root / "meta" / "snap.yaml"),
                "streaming": (
                    "streaming=" in hook.read_text(encoding="utf-8") if hook.exists() else None
                ),
            }
    _SNAP_METADATA[key] = meta
    return meta


def _snap_yaml_command(snap_yaml: Path) -> str | None:
    """The command that invokes this snap's modelctl CLI, from ``meta/snap.yaml``.

    Snapd exposes an app as a bare ``<snap>`` only when the app name matches the
    snap name, and as ``<snap>.<app>`` otherwise. ``myna-funasr`` names its CLI
    app ``funasr``, so its command is ``myna-funasr.funasr`` - assuming the snap
    name works for whisper and fails for funasr, which is exactly what
    it did. The CLI app is the non-daemon one.
    """
    if not snap_yaml.exists():
        return None
    parsed = yaml.safe_load(snap_yaml.read_text(encoding="utf-8")) or {}
    snap = parsed.get("name")
    for name, app in (parsed.get("apps") or {}).items():
        if isinstance(app, dict) and "daemon" not in app:
            return str(name) if name == snap else f"{snap}.{name}"
    return None


def show_machine(cli: str) -> dict[str, Any]:
    """Hardware detection straight from modelctl, not hand-annotated YAML.

    Hardware is a property of the machine, so any installed inference snap can
    answer for all of them. Hand-written provenance is the kind that goes stale
    without anyone noticing.
    """
    out = _capture([cli, "show-machine", "--format=json"], timeout=60)
    if out.returncode != 0:
        return {}
    try:
        machine: dict[str, Any] = json.loads(out.stdout)
    except json.JSONDecodeError:
        return {}
    return machine
