"""Snap lifecycle and measured configuration axes."""

from __future__ import annotations

import json
import subprocess
from pathlib import Path
from typing import TYPE_CHECKING, Any

from myna.benchmarker._pace import MAX, paced_label, parse_paces
from myna.benchmarker._schedule import Schedule, parse_schedule
from myna.benchmarker._snap_artifacts import (
    ArtifactFile,
    EngineInfo,
    Installed,
    SnapMetadata,
    TargetUnavailable,
    _artifact_file,
    _capture,
    _download,
    _installed_components,
    _resolve_files,
    _run,
    _snap_list_row,
    engine_blocked_here,
    snap_metadata,
    wait_for_socket,
)
from myna.benchmarker._sweep_config import BATCH, STREAMING, Variant, parse_variants, variants_for

if TYPE_CHECKING:
    from myna.benchmarker.machine import Machine
    from myna.testbed.corpus import Clip

# Snaps this runner is allowed to remove. Purging is destructive (it drops
# $SNAP_COMMON and $SNAP_DATA), so it is restricted to the backends this project
# builds. Anything else on the machine is off limits, whatever the config says.
PURGEABLE = frozenset(
    {
        "myna-whisper",
        "myna-parakeet",
        "myna-funasr",
        "myna-nemotron",
        "myna-indicconformer",
        "myna-fake-backend",
    }
)


class SnapTarget:
    """A packed snap: purge, sideload, measure, purge."""

    def __init__(
        self,
        spec: dict[str, Any],
        root: Path,
        label_suffix: str = "",
        schedule: Schedule | None = None,
        paces: tuple[str, ...] = (MAX,),
    ):
        self.snap: str = spec["snap"]
        if self.snap not in PURGEABLE:
            raise SystemExit(
                f"{self.snap!r} is not in the purge allowlist {sorted(PURGEABLE)} - "
                "this runner removes what it benchmarks, so it refuses unknown snaps"
            )
        # Repeats, warmup and seed: the config's, with this target's overrides.
        self.schedule: Schedule = parse_schedule(spec, schedule or Schedule(), self.snap)
        self.paces: tuple[str, ...] = parse_paces(spec, paces, self.snap)
        self.label_suffix = label_suffix
        self.channel: str | None = spec.get("channel")
        if self.channel and spec.get("files"):
            raise SystemExit(f"{self.snap}: target takes files: or channel:, not both")
        if self.channel:
            self.store_dir: Path = root / "store" / self.snap
            self.files: list[str] = _download(
                self.snap, self.channel, list(spec.get("components") or []), self.store_dir
            )
        elif spec.get("files"):
            self.files = _resolve_files(list(spec["files"]), root, self.snap)
        else:
            raise SystemExit(
                f"{self.snap}: target needs files: - paths or globs naming the packed "
                "snap and the components to install with it - or channel: to install "
                "from the store"
            )
        self.snap_file: Path = next(Path(f) for f in self.files if f.endswith(".snap"))
        # The snap name is the command only when an app shares it, which is true
        # for none of these snaps, so it is read out of the artefact's
        # meta/snap.yaml. The fallback is for a snap that cannot be unsquashed.
        self.cli: str = spec.get("cli") or self._metadata().get("cli") or self.snap
        self.service: str = spec.get("service") or f"{self.snap}.server"
        self.socket: Path = Path(
            spec.get("socket") or f"/var/snap/{self.snap}/common/share/provider/myna.sock"
        )
        # Optional allowlist: which model variants to sweep. Omitted = every
        # option the active engine declares.
        self.only_models: list[str] = list(spec.get("models") or [])
        # Optional: the clip languages this target is scored on. Omitted = all.
        self.languages: set[str] = set(spec.get("languages") or [])
        # Optional engine axis: which engines to measure, each in turn. Omitted
        # = one pass on whatever hardware detection picks (see engines_to_sweep).
        self.only_engines: list[str] = list(spec.get("engines") or [])
        self.variants: list[Variant] = parse_variants(spec, self.snap)
        # Filled in after install, from the snap itself. The config never says.
        self.engine: str | None = None
        self.model: str | None = None
        self.streaming: bool = False
        self.config_suffix: str = ""
        # Shipped value of every key any config touches, read once per engine
        # so a config that omits a key restores it rather than inheriting the
        # previous config's value.
        self._baseline: dict[str, str] = {}
        # The complete key=value assignment the current cell is serving under,
        # stamped onto every record it produces. Without it a label is the only
        # record of what ran, and a label is a name someone chose.
        self.applied: dict[str, str] = {}
        # Engines this machine cannot run, filled in by check_machine.
        self.blocked: dict[str, str] = {}

    def own(self, clips: list[Clip]) -> list[Clip]:
        """The clips in this target's ``languages``, or all of them."""
        return [c for c in clips if not self.languages or c.language in self.languages]

    def check_machine(self, machine: Machine) -> None:
        """Rule out engines this machine cannot run, before anything installs.

        A target left with none is unavailable in exactly the sense an unpacked
        one is: a state of the machine, not a mistake in the config. That is
        what lets a GPU-only target sit in the config permanently instead of
        being commented out - on a GPU box it runs, on this one it is skipped,
        and neither needs an edit.
        """
        engines = self.static_engines()
        self.blocked = {
            name: reason
            for name, detail in engines.items()
            if (reason := engine_blocked_here(detail.get("devices") or {}, machine))
        }
        wanted = self.only_engines or list(engines)
        unrunnable = [e for e in wanted if e in self.blocked]
        if engines and wanted and len(unrunnable) == len(wanted):
            raise TargetUnavailable(
                f"{self.snap}: no engine it ships can run here "
                f"({'; '.join(f'{e}: {self.blocked[e]}' for e in unrunnable)})"
            )

    def _metadata(self) -> SnapMetadata:
        """Engines, CLI app and streaming toggle, read out of the packed snap."""
        return snap_metadata(self.snap_file)

    def static_engines(self) -> dict[str, EngineInfo]:
        """Engines this snap ships, read without installing it."""
        return self._metadata().get("engines") or {}

    def static_streaming(self) -> bool | None:
        """Whether the snap declares an emission-mode toggle, read offline."""
        return self._metadata().get("streaming")

    # -- identity ---------------------------------------------------------

    def _label_for(self, mode: str, config_suffix: str, pace: str = MAX) -> str:
        snap = f"{self.snap}+{self.label_suffix}" if self.label_suffix else self.snap
        parts = [snap, self.engine or "unknown-engine"]
        if self.model:
            parts.append(self.model)
        cell = f"{mode}-{config_suffix}" if config_suffix else mode
        parts.append(paced_label(cell, pace))
        return "/".join(parts)

    @property
    def label(self) -> str:
        """``<snap>[+suffix]/<engine>/<model>/<mode>[-<config>]``.

        The engine is the one the sweep selected or the one auto-selection
        landed on; either way it is read back from the snap with ``show-engine``
        rather than taken on trust. The model is whichever variant the sweep is
        currently on.
        """
        return self._label_for(STREAMING if self.streaming else BATCH, self.config_suffix)

    def cell_label(self, mode: str, variant: Variant | None, pace: str = MAX) -> str:
        """The label a cell will carry, before it has been applied.

        Applying a cell can fail - a value the engine refuses takes the daemon
        down - and the failure has to be recorded against the row that caused
        it, which means naming the row before trying it.
        """
        return self._label_for(mode, variant.label if variant else "", pace)

    # -- lifecycle --------------------------------------------------------

    def purge(self) -> None:
        """Remove the snap and its data. A no-op if it was never installed."""
        subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            ["snap", "remove", "--purge", self.snap],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
            capture_output=True,
            text=True,
            check=False,
        )

    def start(self) -> None:
        """Install the snap and leave it stopped, with no engine selected yet.

        Selection is a separate step because it is an axis: ``select_engine`` is
        called once per engine the target sweeps.
        """
        self.purge()
        print(
            f"[{self.snap}] installing {len(self.files)} file(s): "
            f"{[Path(f).name for f in self.files]}"
        )
        if self.channel:
            # Acked assertions make it the store's snap: its snap-id,
            # declaration and auto-connections, exactly what a user gets.
            for assertion in sorted(self.store_dir.glob("*.assert")):
                _run(["snap", "ack", str(assertion)])
            _run(["snap", "install", *self.files])
        else:
            _run(["snap", "install", "--dangerous", *self.files])
        self._connect_plugs()

    def hash_files(self) -> list[ArtifactFile]:
        """Name, size and sha3-384 of each file to sideload.

        Called before ``start``: hashing a multi-GB component is seconds of
        full-core work, which must not land just ahead of the cold load.
        """
        return [_artifact_file(Path(f)) for f in self.files]

    def installed(self, files: list[ArtifactFile]) -> Installed:
        """What is installed: the ``files`` sideloaded, and what snapd made of them.

        The hashes pin the exact build; the version and revisions are how
        snapd names it, which is what a reader compares against ``snap list``.
        Anything snapd will not say is None, never a guess.
        """
        listing = _capture(["snap", "list", "--unicode=never", self.snap])
        version, revision = (
            _snap_list_row(listing.stdout, self.snap) if listing.returncode == 0 else (None, None)
        )
        info = _capture(["snap", "info", "--unicode=never", self.snap])
        return {
            "snap": self.snap,
            "version": version,
            "revision": revision,
            "components": _installed_components(info.stdout) if info.returncode == 0 else None,
            "files": files,
        }

    def select_engine(self, name: str | None = None) -> None:
        """Activate an engine and bring the socket up on it.

        ``None`` leaves the choice to hardware detection, which is what a target
        that does not name engines wants. A name is an override, and the only
        way to measure the engine the machine would not have picked - a CPU
        number from a box with a GPU in it, or the reverse.
        """
        # Before the first selection the daemon is crash-looping toward its
        # systemd start limit (install left no active engine); after one it is
        # serving. Stop covers both, then clear the failure state, both *before*
        # `use-engine`: it restarts the snap itself and reports the whole
        # selection as failed if systemd refuses. Stop first, or the loop can
        # re-fail between the reset and the start.
        # Engines can offer different weights, so nothing about the previous
        # engine's model survives the switch.
        self.model = None
        subprocess.run(["snap", "stop", self.service], capture_output=True, check=False)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml
        self._reset_failed()
        self._select_engine(name)
        subprocess.run(["snap", "start", self.service], capture_output=True, check=False)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml
        if not wait_for_socket(self.socket):
            raise SystemExit(
                f"[{self.snap}] socket {self.socket} did not appear - "
                f"check: journalctl -u snap.{self.service}"
            )
        self._describe()
        self._read_baseline()

    def engines_to_sweep(self) -> list[str | None]:
        """The engines this target measures, in order; ``[None]`` = auto-select.

        Naming engines is the only way to compare them: one machine runs one
        auto-selection, so without this a GPU box can never produce the CPU row
        it is being compared against, and a config written for both machines
        silently measures whichever half the hardware chose.
        """
        available = self.static_engines() or {}
        if not self.only_engines:
            # Auto-selection, unless this machine has ruled some engines out and
            # left exactly one standing - then name it, because `--auto` would
            # be scoring engines it cannot pick against one it can.
            runnable = [e for e in available if e not in self.blocked]
            return [runnable[0]] if len(available) > 1 and len(runnable) == 1 else [None]
        unknown = [e for e in self.only_engines if available and e not in available]
        if unknown:
            raise SystemExit(
                f"{self.snap}: engines: names {unknown}, which this snap does not ship "
                f"(it has {sorted(available)})"
            )
        return [e for e in self.only_engines if e not in self.blocked]

    def stop(self) -> None:
        self.purge()

    def _connect_plugs(self) -> None:
        """Connect the interfaces a sideloaded snap does not get automatically.

        ``snap install --dangerous`` carries no snap declaration, so
        manual-connect plugs stay unconnected. The one that matters is
        ``hardware-observe``: the install hook checks ``snapctl is-connected
        hardware-observe`` before running ``use-engine --auto``; without it the
        snap installs with no active engine and the daemon exits 1 every start.
        """
        out = _capture(["snap", "connections", self.snap]).stdout
        for line in out.splitlines()[1:]:  # skip the header row
            parts = line.split()
            # Columns: Interface, Plug, Slot, Notes. An unconnected plug has "-"
            # for its slot; a plug of "-" means the row is a slot this snap offers.
            if len(parts) >= 3 and parts[2] == "-" and parts[1] != "-":
                print(f"[{self.snap}] connecting {parts[1]}")
                subprocess.run(["snap", "connect", parts[1]], capture_output=True, check=False)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml

    def _reset_failed(self) -> None:
        """Clear the systemd failure state left by the engine-less install."""
        subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            ["systemctl", "reset-failed", f"snap.{self.service}.service"],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
            capture_output=True,
            check=False,
        )

    def _select_engine(self, name: str | None = None) -> None:
        """Activate an engine, since sideloading skipped the hook that would.

        ``--auto`` only where there is an actual choice *and* the config named
        none. Most of these snaps ship a single CPU engine and deliberately
        avoid hardware scoring (their engine scripts bypass ``modelctl run`` for
        exactly that reason), so they carry neither pciutils nor a
        ``hardware-observe`` plug on the CLI app. Demanding auto-selection from
        them fails on lspci to answer a question with one possible answer.

        A named engine is taken at its word and never falls back: silently
        measuring the CPU engine under a config that asked for the GPU one
        produces a row that is wrong in the one way nobody checks.

        ``--no-restart`` because the caller starts the service afterwards; left
        to itself, ``use-engine`` restarts the snap as a side effect and reports
        the whole selection as failed if that start does not take.
        """
        engines = self._engines()
        if name is not None:
            print(f"[{self.snap}] use-engine {name} (named by config)")
            result = _capture([self.cli, "use-engine", name, "--assume-yes", "--no-restart"])
            if result.returncode != 0:
                raise SystemExit(
                    f"[{self.snap}] engine {name!r} could not be selected on this machine: "
                    f"{result.stderr.strip()}"
                )
            return
        selector = [engines[0]] if len(engines) == 1 else ["--auto"]
        print(f"[{self.snap}] engines={engines or '(unknown)'} -> use-engine {selector[0]}")
        result = _capture([self.cli, "use-engine", *selector, "--assume-yes", "--no-restart"])
        if result.returncode == 0:
            return
        # --auto can fail where hardware-observe is disconnected. Fall back to
        # the first engine the snap lists rather than losing the whole target.
        if engines and selector != [engines[0]]:
            print(f"[{self.snap}] --auto failed; selecting first engine: {engines[0]}")
            _run([self.cli, "use-engine", engines[0], "--assume-yes", "--no-restart"])
            return
        raise SystemExit(f"[{self.snap}] no engine could be selected: {result.stderr.strip()}")

    def _engines(self) -> list[str]:
        """Engine names, from the snap if it will say, else the source tree."""
        out = _capture([self.cli, "list-engines", "--format=json"])
        if out.returncode == 0:
            try:
                return [e["name"] for e in json.loads(out.stdout).get("engines", [])]
            except (ValueError, KeyError, TypeError):
                pass
        return sorted(self.static_engines())

    def _describe(self) -> None:
        """Ask the snap which engine auto-selection actually landed on."""
        self.engine = self._modelctl_field(["show-engine", "--format=json"], ("name", "engine"))
        print(f"[{self.snap}] serving engine={self.engine}")

    def _read_baseline(self) -> None:
        """Record the shipped value of every key any config touches.

        Settings persist across a sweep, so a config that sets compute-type=int8
        would leak into the next config that does not mention it. Restoring from
        this baseline makes each row a complete assignment rather than a
        difference from whatever ran before it.
        """
        self._baseline = {}
        keys = sorted({k for v in self._variants_here() for k in v.settings})
        for key in keys:
            got = _capture([self.cli, "get", key])
            if got.returncode != 0:
                raise SystemExit(
                    f"[{self.snap}] config key {key!r} is not offered by this snap "
                    f"(engine {self.engine}); scope it with engines: [<engine>], "
                    "drop it from configs:, or fix the name"
                )
            self._baseline[key] = got.stdout.strip()
        if self._baseline:
            print(f"[{self.snap}] config baseline: {self._baseline}")

    def _variants_here(self) -> list[Variant]:
        """Config points that apply to the engine currently active.

        Not every engine takes every knob - ``compute-type`` exists on whisper
        and on nothing else, and its legal values differ between whisper's own
        two engines - so a config point scoped to another engine must not be
        read, set, or counted as a row here.
        """
        return [v for v in self.variants if not v.engines or self.engine in v.engines]

    def cells(self, modes: list[str]) -> list[tuple[str, Variant | None]]:
        """Every (mode, config point) pair to measure on the active engine."""
        return [
            (mode, variant)
            for mode in modes
            for variant in variants_for(self._variants_here(), mode, self.engine)
        ]

    # -- axes -------------------------------------------------------------

    def models(self) -> list[str]:
        """Model variants the active engine offers, in manifest order.

        ``list-models --format=json`` lists exactly the active engine's
        ``model.options`` - so a CPU engine and a GPU engine can legitimately
        offer different weights.
        """
        out = _capture([self.cli, "list-models", "--format=json"])
        if out.returncode != 0:
            return []
        try:
            found = [m["name"] for m in json.loads(out.stdout).get("models", [])]
        except (ValueError, KeyError, TypeError):
            return []
        if not self.only_models:
            return found
        unknown = set(self.only_models) - set(found)
        if unknown:
            raise SystemExit(
                f"{self.snap}: configured models not offered by {self.engine}: {sorted(unknown)}"
            )
        return [m for m in found if m in set(self.only_models)]

    def supports_streaming(self) -> bool:
        """Whether the snap exposes an emission-mode toggle.

        The config key *is* the capability declaration: a snap whose adapter has
        no progressive path never sets it, so a missing key means "batch is
        the only mode", not "unconfigured".
        """
        return _capture([self.cli, "get", "streaming"]).returncode == 0

    def use_model(self, model: str) -> None:
        """Switch weights and come back up cold.

        ``use-model`` restarts the snap, which unloads the previous weights - so
        each variant is measured from a genuine cold load, and only one model is
        ever resident.
        """
        _run([self.cli, "use-model", model, "--assume-yes"])
        self.model = model
        if not wait_for_socket(self.socket):
            raise SystemExit(f"[{self.snap}] socket did not return after switching to {model}")

    def apply(self, *, mode: str, variant: Variant | None, togglable: bool) -> None:
        """Put the snap in one matrix cell, in a single restart.

        The emission toggle and every config key are written in one ``set`` call
        so a cell costs one restart, not one per key. Keys the variant omits are
        restored from the baseline, so a cell is an absolute configuration and
        not a difference from the cell before it.
        """
        settings = dict(self._baseline)
        if variant is not None:
            settings.update(variant.settings)
        args = [f"{k}={v}" for k, v in sorted(settings.items())]
        if togglable:
            settings["streaming"] = "true" if mode == STREAMING else "false"
            args.insert(0, f"streaming={settings['streaming']}")
        if args:
            _run([self.cli, "set", "--assume-yes", "--no-restart", *args])
        self.streaming = mode == STREAMING
        self.config_suffix = variant.label if variant else ""
        self.applied = settings
        subprocess.run(["snap", "restart", self.service], capture_output=True, check=False)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml
        if not wait_for_socket(self.socket):
            raise SystemExit(f"[{self.snap}] socket did not return after switching to {self.label}")

    def _modelctl_field(self, args: list[str], keys: tuple[str, ...]) -> str | None:
        out = _capture([self.cli, *args])
        if out.returncode != 0:
            return None
        try:
            data = json.loads(out.stdout)
        except json.JSONDecodeError:
            return None
        if isinstance(data, dict):
            for key in keys:
                value = data.get(key)
                if isinstance(value, str):
                    return value
        return None

    @property
    def pid(self) -> int | None:
        """Best-effort daemon PID for resource sampling (systemd MainPID)."""
        out = _capture(
            ["systemctl", "show", f"snap.{self.service}.service", "--property=MainPID", "--value"],
            timeout=5,
        )
        value = out.stdout.strip()
        return int(value) if value.isdigit() and int(value) > 0 else None
