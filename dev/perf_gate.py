#!/usr/bin/env python3
"""Gate performance on chug: streaming, batch and file transcription.

    python3 dev/perf_gate.py [--tree DIR] [--update-baseline]     (or: make perf-gate)

Starts the tree's Parakeet server (``python -m myna.server``, the adapter the
snap runs, with its language guard) in its own systemd scope and sweeps a
fixed FLEURS clip set through ``myna-bench bench``, the benchmarker the lab
gate uses: three journeys,

    streaming  a realtime-paced clip, latency from the last audio to the final
    batch      the same clips flat out, latency from the last audio to the final
    file       one ~5 minute clip flat out, wall time and real-time factor

and three through the built client, release binaries of the tree:

    dictation-streaming, dictation-batch, dictation-batch-long
               a ~30 s session through ``myna-desktop`` (own scope, private
               bus, virtual microphone, IBus, a GTK field), latency from the
               stop toggle to the last change of the field
    transcribe ``myna transcribe`` on the ~5 minute clip, the core in-process

The client's CPU, instructions and peak memory are judged as ``client_*``
beside the backend's.

Latency is noisy, so each journey also carries proxies that are not: CPU
seconds per audio second (the scope's cpu.stat), instructions and context
switches per audio second (perf stat on the server), and the peak of the
cgroup's anonymous memory, the server's and the daemon's (memory.stat, polled;
memory.peak counts page cache and swings 300 MB on one commit). They are compared
with the baseline kept in dev/ for this machine, with a threshold each; a red names
the journey and the metric. Every run is appended to results/perf-history.jsonl and
rendered in results/perf-trend.html.

Preflight is ``myna-bench check --sweep`` (governor, load, competing
servers): on a machine it refuses, the gate refuses to judge (exit 3).

Exit 0 within thresholds, 1 on a breach, 3 when the machine is not fit.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import html
import json
import os
import re
import shutil
import signal
import socket as socketlib
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import wave
from pathlib import Path
from typing import Any, NamedTuple

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
CACHE = Path.home() / ".cache/myna"
JOURNEYS = (
    "streaming",
    "batch",
    "file",
    "streaming-long",
    "dictation-streaming",
    "dictation-batch",
    "dictation-batch-long",
    "transcribe",
)

# Fractions a metric may grow over its baseline before it is red. Instructions
# repeat to about 1% on one machine, CPU seconds to 3%, latency to 10 to 15%.
THRESHOLDS = {
    "latency_median": 0.20,
    "latency_p95": 0.30,
    "cpu_s_per_audio_s": 0.10,
    "instructions_per_audio_s": 0.10,
    "voluntary_switches_per_audio_s": 0.15,
    "anon_peak_mb": 0.15,
    "latency_median_listened": 0.20,
    "latency_median_skipped": 0.20,
    "session_cpu_s_listened": 0.10,
    "session_cpu_s_skipped": 0.10,
    "rtf": 0.20,
    "client_cpu_s_per_audio_s": 0.10,
    "client_instructions_per_audio_s": 0.10,
    "client_memory_mb": 0.15,
    "client_voluntary_switches_per_audio_s": 0.15,
}
MEMORY_METRIC = "cgroup-anon-polled"
# One transcribe is 8 s and its cpu per audio second swung 0.087 to 0.108 across
# runs of one build: the median of five is steadier than of three.
TRANSCRIBE_REPEATS = 5
# The dictation-batch clip: under the 30 s the batch loop arms its pause cut at,
# so a stop never meets a cut. dictation-batch-long speaks the 30 s clip with the
# silence after its last word cut off: the journey stops 0.3 s after the audio,
# under the 0.5 s of silence that cuts, so the decode of a cut never races the
# stop (a stop 0.5 s after a cut swung the row between 55 and 150 ms).
DICTATION_SHORT_S = 12.0
SPEECH_FRAME_S = 0.02
SPEECH_RMS = 0.01
SPEECH_KEEP_S = 0.05
SESSION_TIMEOUT_S = 900
CLIENT_JOURNEYS = {
    "dictation-streaming",
    "dictation-batch",
    "dictation-batch-long",
    "transcribe",
}
CLIENT = [
    "client_cpu_s_per_audio_s",
    "client_instructions_per_audio_s",
    "client_memory_mb",
]
DICTATION = [
    "latency_median_listened",
    "latency_median_skipped",
    "session_cpu_s_listened",
    "session_cpu_s_skipped",
    "latency_p95",
    "cpu_s_per_audio_s",
    "instructions_per_audio_s",
    "voluntary_switches_per_audio_s",
    "anon_peak_mb",
    *CLIENT,
    "client_voluntary_switches_per_audio_s",
]
# Per journey, the metrics that are judged. The file journey's latency is one
# clip's wall time, which rtf already says.
JUDGED = {
    "streaming": [
        "latency_median",
        "latency_p95",
        "cpu_s_per_audio_s",
        "instructions_per_audio_s",
        "voluntary_switches_per_audio_s",
        "anon_peak_mb",
    ],
    "batch": [
        "latency_median",
        "latency_p95",
        "cpu_s_per_audio_s",
        "instructions_per_audio_s",
        "voluntary_switches_per_audio_s",
        "anon_peak_mb",
    ],
    "streaming-long": [
        "latency_median",
        "latency_p95",
        "cpu_s_per_audio_s",
        "instructions_per_audio_s",
        "voluntary_switches_per_audio_s",
        "anon_peak_mb",
    ],
    "file": ["rtf", "cpu_s_per_audio_s", "instructions_per_audio_s", "anon_peak_mb"],
    "dictation-streaming": DICTATION,
    "dictation-batch": DICTATION,
    "dictation-batch-long": DICTATION,
    "transcribe": [
        "rtf",
        "cpu_s_per_audio_s",
        "instructions_per_audio_s",
        "anon_peak_mb",
        "client_cpu_s_per_audio_s",
        "client_instructions_per_audio_s",
        "client_memory_mb",
    ],
}
# Below this a latency or count is quantisation, not a measurement: a +20%
# threshold on 0.003 s would flag a timer tick.
FLOORS = {
    "latency_median": 0.02,
    "latency_p95": 0.02,
    "latency_median_listened": 0.02,
    "latency_median_skipped": 0.02,
    "voluntary_switches_per_audio_s": 1.0,
    "client_voluntary_switches_per_audio_s": 1.0,
}


def percentile(values: list[float], q: float) -> float:
    ordered = sorted(values)
    if not ordered:
        return float("nan")
    k = (len(ordered) - 1) * q
    lo = int(k)
    hi = min(lo + 1, len(ordered) - 1)
    return ordered[lo] + (ordered[hi] - ordered[lo]) * (k - lo)


def breach_list(
    current: dict[str, dict[str, float]],
    baseline: dict[str, dict[str, float]],
    thresholds: dict[str, float] = THRESHOLDS,
) -> list[dict[str, Any]]:
    """The breaches as data: journey, metric, value, limit, baseline, growth."""
    out = []
    for journey, metrics in current.items():
        base = baseline.get(journey)
        if base is None:
            continue
        for name in JUDGED[journey]:
            if name not in metrics or name not in base or not base[name]:
                continue
            got, want = metrics[name], base[name]
            if want < FLOORS.get(name, 0.0):
                continue
            limit = want * (1 + thresholds[name])
            if got > limit:
                out.append(
                    {
                        "journey": journey,
                        "metric": name,
                        "value": got,
                        "limit": limit,
                        "baseline": want,
                        "allowed": thresholds[name],
                        "growth": got / want - 1,
                    }
                )
    return out


def describe(b: dict[str, Any]) -> str:
    return (
        f"{b['journey']} {b['metric']}: {b['value']:.4g} > {b['limit']:.4g}"
        f" (baseline {b['baseline']:.4g}, +{b['allowed']:.0%} allowed,"
        f" +{b['growth']:.0%} seen)"
    )


def compare(
    current: dict[str, dict[str, float]],
    baseline: dict[str, dict[str, float]],
    thresholds: dict[str, float] = THRESHOLDS,
) -> list[str]:
    """The breaches, each naming journey, metric, both values and the limit."""
    return [describe(b) for b in breach_list(current, baseline, thresholds)]


def cpu_list(text: str) -> set[int]:
    """The CPUs of a sysfs list such as ``8-15,24-31``."""
    cpus: set[int] = set()
    for part in text.strip().split(","):
        low, _, high = part.partition("-")
        cpus.update(range(int(low), int(high or low) + 1))
    return cpus


def l3_pin(sysfs: Path = Path("/sys/devices/system/cpu")) -> str:
    """The CPUs of the smaller L3 domain, or "" on a host with one L3.

    On a chip with two L3 domains (a Ryzen 9 7950X3D: one 96 MB V-cache CCD, one
    32 MB CCD that clocks higher) the scheduler splits the gate's processes
    between them and the same code costs 10% more cycles on one than the other.
    The smaller L3 sits on the faster CCD; equal domains tie on the lowest CPU.
    """
    domains: dict[str, int] = {}
    for cache in sysfs.glob("cpu[0-9]*/cache/index*"):
        try:
            if (cache / "level").read_text().strip() != "3":
                continue
            shared = (cache / "shared_cpu_list").read_text().strip()
            size = int((cache / "size").read_text().strip().rstrip("K"))
        except (OSError, ValueError):
            continue
        domains[shared] = size
    if len(domains) < 2:
        return ""
    return min(domains, key=lambda shared: (domains[shared], min(cpu_list(shared))))


def pin_to_l3() -> str:
    """Pin this process, and so every process the gate starts, to one L3 domain."""
    pin = l3_pin()
    if pin:
        os.sched_setaffinity(0, cpu_list(pin))
    return pin


def guard_stamp(guard: Path) -> dict[str, str]:
    """What the language guard was measured with: its directory name and a hash
    of its files, so a re-exported detector (30 s to 10 s windows) is told apart
    from code drift. ``none`` when the guard is off."""
    if str(guard) == "none":
        return {"model": "none"}
    digest = hashlib.sha256()
    for f in sorted(guard.rglob("*")):
        if f.is_file():
            digest.update(f.relative_to(guard).as_posix().encode())
            with f.open("rb") as fp:
                while chunk := fp.read(1 << 20):
                    digest.update(chunk)
    stamp = guard / "UPSTREAM_REVISION"
    found = {"model": guard.name, "sha256": digest.hexdigest()[:16]}
    if stamp.is_file():
        found["stamp"] = stamp.read_text(encoding="utf-8").strip()
    return found


def last_green(history: list[dict[str, Any]], host: str, rev: str) -> str | None:
    """The revision of the latest judged green run on this host that is not rev."""
    for row in reversed(history):
        if row.get("host") != host or row.get("rev") == rev:
            continue
        if row.get("verdict", "ok" if not row.get("breaches") else "red") == "ok":
            return row.get("rev")
    return None


def summarise(reps: list[dict[str, Any]], anon_peak_mb: float) -> dict[str, float]:
    """One journey's numbers from its repeats: each rep is
    ``{"latencies": [...], "audio_s": x, "cpu_s": x, "instructions": x,
    "context_switches": x, "wall_s": x}``."""
    latencies = [x for r in reps for x in r["latencies"]]

    def per_audio(key: str) -> float:
        return statistics.median(r[key] / r["audio_s"] for r in reps)

    client: dict[str, float] = {}
    if all("client_cpu_s" in r for r in reps):
        client = {
            "client_cpu_s_per_audio_s": per_audio("client_cpu_s"),
            "client_instructions_per_audio_s": per_audio("client_instructions"),
            "client_memory_mb": max(r["client_memory_mb"] for r in reps),
        }
        # Recorded, not judged: where the client's CPU time goes. The blocking
        # waits are judged (the level meter's wakeups cost 50% of them and
        # 15% of the CPU, which the CPU limit alone let through for a week).
        for key, name in (
            ("client_user_s", "client_user_cpu_s_per_audio_s"),
            ("client_system_s", "client_system_cpu_s_per_audio_s"),
            ("client_voluntary_switches", "client_voluntary_switches_per_audio_s"),
            ("client_involuntary_switches", "client_involuntary_switches_per_audio_s"),
        ):
            if all(key in r for r in reps):
                client[name] = per_audio(key)
    return {
        **client,
        "latency_median": statistics.median(latencies),
        "latency_p95": percentile(latencies, 0.95),
        "rtf": statistics.median(r["wall_s"] / r["audio_s"] for r in reps),
        "cpu_s_per_audio_s": per_audio("cpu_s"),
        "instructions_per_audio_s": per_audio("instructions"),
        "context_switches_per_audio_s": per_audio("context_switches"),
        **(
            {"voluntary_switches_per_audio_s": per_audio("voluntary_switches")}
            if all("voluntary_switches" in r for r in reps)
            else {}
        ),
        "anon_peak_mb": anon_peak_mb,
        "clips": len(reps[0]["latencies"]),
        "repeats": len(reps),
    }


def parse_perf(text: str) -> dict[str, float]:
    """``perf stat -x,`` lines: value,unit,event,...

    A hybrid CPU (Intel P and E cores) reports a hardware event once per core
    type, as ``cpu_core/instructions/`` and ``cpu_atom/instructions/``. A task
    runs on one type at a time, so the two sum to the event's count."""
    out: dict[str, float] = {}
    for line in text.splitlines():
        fields = line.split(",")
        if len(fields) < 3 or not re.fullmatch(r"\d+", fields[0].strip() or "x"):
            continue
        event = re.sub(r"^cpu_(?:core|atom)/(.+)/$", r"\1", fields[2].split(":")[0])
        out[event] = out.get(event, 0.0) + float(fields[0])
    return out


# -- the machine ---------------------------------------------------------------


def cgroup_dir(pid: int) -> Path:
    line = Path(f"/proc/{pid}/cgroup").read_text().strip().splitlines()[0]
    return Path("/sys/fs/cgroup") / line.split(":", 2)[2].lstrip("/")


def cpu_seconds(cg: Path) -> float:
    for line in (cg / "cpu.stat").read_text().splitlines():
        if line.startswith("usage_usec"):
            return int(line.split()[1]) / 1e6
    raise RuntimeError(f"no usage_usec in {cg}/cpu.stat")


def cpu_split(cg: Path) -> tuple[float, float]:
    """The cgroup's user and system CPU seconds: where the time went, not how much."""
    got = {}
    for line in (cg / "cpu.stat").read_text().splitlines():
        key, _, value = line.partition(" ")
        got[key] = value
    return int(got["user_usec"]) / 1e6, int(got["system_usec"]) / 1e6


def anon_mb(cg: Path) -> float:
    for line in (cg / "memory.stat").read_text().splitlines():
        if line.startswith("anon "):
            return int(line.split()[1]) / 2**20
    return 0.0


class Server:
    """The tree's Parakeet server in a scope of its own, so its cpu.stat and
    memory.stat are the server's alone. It publishes a share, so ``self.dir``
    is a provider directory the client binaries discover it in."""

    def __init__(
        self,
        tree: Path,
        python: str,
        model: Path,
        guard: Path,
        streaming: bool,
        adapter: str = "parakeet",
        extra: tuple[str, ...] = (),
    ) -> None:
        self.dir = Path(tempfile.mkdtemp(prefix="perf-gate-", dir=os.environ.get("TMPDIR")))
        self.share = self.dir / "share"
        self.share.mkdir()
        self.socket = self.share / "myna.sock"
        src = tree / "server/src"
        args = [
            "--adapter",
            adapter,
            "--model",
            str(model),
            "--preload",
            "--socket",
            str(self.socket),
            "--streaming" if streaming else "--no-streaming",
            "--share-provider",
            "--provider-id",
            f"myna-{adapter}",
        ]
        if (
            adapter == "parakeet"
            and str(guard) != "none"
            and "--language-guard-model" in (src / "myna/server/cli.py").read_text()
        ):
            args += ["--language-guard-model", str(guard)]
        args += extra
        cmd = [
            "systemd-run",
            "--user",
            "--scope",
            "--collect",
            "-q",
            "-p",
            "MemoryAccounting=yes",
            python,
            "-m",
            "myna.server",
            *args,
        ]
        self.log = (self.dir / "server.log").open("w")
        self.proc = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            cmd, env={**os.environ, "PYTHONPATH": str(src)}, stdout=self.log, stderr=self.log
        )
        deadline = time.time() + 180
        while not self.socket.exists():
            if self.proc.poll() is not None or time.time() > deadline:
                raise RuntimeError(
                    f"server did not listen:\n{(self.dir / 'server.log').read_text()[-2000:]}"
                )
            time.sleep(0.5)
        self.cg = cgroup_dir(self.proc.pid)
        if not self.cg.name.startswith("run-"):
            raise RuntimeError(f"the server is not in a scope of its own: {self.cg}")
        self._peak_lock = threading.Lock()
        self._anon_peak = anon_mb(self.cg)
        self._sampling = True
        self._sampler = threading.Thread(target=self._sample, daemon=True)
        self._sampler.start()

    def _sample(self) -> None:
        while self._sampling:
            with contextlib.suppress(OSError), self._peak_lock:
                self._anon_peak = max(self._anon_peak, anon_mb(self.cg))
            time.sleep(0.1)

    def reset_anon_peak(self) -> None:
        """Start a journey's peak from what the server holds now, not from the
        highest point an earlier journey on the same server reached."""
        with self._peak_lock:
            self._anon_peak = anon_mb(self.cg)

    def anon_peak_mb(self) -> float:
        with self._peak_lock:
            return max(self._anon_peak, anon_mb(self.cg))

    def stop(self) -> None:
        self._sampling = False
        self.proc.send_signal(signal.SIGTERM)
        try:
            self.proc.wait(30)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        self.log.close()
        shutil.rmtree(self.dir, ignore_errors=True)


def task_switches(pid: int) -> tuple[int, int]:
    """The voluntary and involuntary context switches of every thread the
    process has now."""
    voluntary = involuntary = 0
    for status in Path(f"/proc/{pid}/task").glob("*/status"):
        try:
            text = status.read_text()
        except OSError:
            continue
        for line in text.splitlines():
            if line.startswith("voluntary_ctxt_switches:"):
                voluntary += int(line.split()[1])
            elif line.startswith("nonvoluntary_ctxt_switches:"):
                involuntary += int(line.split()[1])
    return voluntary, involuntary


class Perf:
    """``perf stat`` on the server's pid for the length of a with block."""

    def __init__(self, pid: int) -> None:
        self.pid = pid
        self.switches0 = task_switches(pid)
        self.out = Path(tempfile.mkstemp(suffix=".perf")[1])
        self.proc = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [  # noqa: S607 - PATH tool of the measured machine; approval in lint-suppressions.toml
                "perf",
                "stat",
                "-x,",
                "-e",
                "instructions,context-switches",
                "-p",
                str(pid),
                "-o",
                str(self.out),
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        time.sleep(0.5)

    def stop(self) -> dict[str, float]:
        self.proc.send_signal(signal.SIGINT)
        self.proc.wait(30)
        text = self.out.read_text()
        self.out.unlink()
        counts = parse_perf(text)
        if "instructions" not in counts:
            raise RuntimeError(f"perf stat counted no instructions:\n{text}")
        voluntary, involuntary = task_switches(self.pid)
        counts["voluntary_switches"] = float(voluntary - self.switches0[0])
        counts["involuntary_switches"] = float(involuntary - self.switches0[1])
        return counts


# -- the corpus ------------------------------------------------------------------


class Corpus(NamedTuple):
    short: Path
    file: Path
    dictation: Path
    dictation_short: Path
    utterance: Path
    dictation_long: Path


def trim_silence_end(pcm: bytes) -> bytes:
    """``pcm`` (16 kHz mono s16le) up to SPEECH_KEEP_S after its last 20 ms
    frame whose RMS reaches SPEECH_RMS: the clip's trailing room tone goes."""
    import numpy as np

    frame = round(SPEECH_FRAME_S * 16000)
    samples = np.frombuffer(pcm, dtype=np.int16).astype(np.float64) / 32768
    frames = len(samples) // frame
    rms = np.sqrt((samples[: frames * frame].reshape(frames, frame) ** 2).mean(axis=1))
    loud = np.flatnonzero(rms >= SPEECH_RMS)
    if not len(loud):
        return pcm
    end = min(len(samples), (int(loud[-1]) + 1) * frame + round(SPEECH_KEEP_S * 16000))
    return pcm[: end * 2]


def corpus(
    src: Path, out: Path, clips: int, file_seconds: float, dictation_seconds: float = 30.0
) -> Corpus:
    """The manifests under ``out``, derived from a FLEURS en_us manifest by
    sorted clip id so every run (and every machine) takes the same audio: the
    first ``clips`` clips, and one clip of the next ones joined to about
    ``file_seconds`` (what a transcribed recording is), and ``audio/dictation.wav``,
    the first clips joined to about ``dictation_seconds`` (what is dictated), which
    ``utterance.json`` also names as one long streaming utterance, and
    ``audio/dictation-short.wav``, the first clips joined to about
    ``DICTATION_SHORT_S``."""
    manifest = json.loads((src / "manifest.json").read_text())
    ordered = sorted(manifest["clips"], key=lambda c: c["id"])
    short, rest = ordered[:clips], ordered[clips:]
    out.mkdir(parents=True, exist_ok=True)
    short_manifest = out / "short.json"
    long_manifest = out / "file.json"
    utterance_manifest = out / "utterance.json"
    dictation = out / "audio/dictation.wav"
    dictation_short = out / "audio/dictation-short.wav"
    dictation_long = out / "audio/dictation-long.wav"
    if not all(
        p.exists()
        for p in (
            short_manifest,
            long_manifest,
            utterance_manifest,
            dictation,
            dictation_short,
            dictation_long,
        )
    ):
        for clip in short:
            link = out / clip["path"]
            link.parent.mkdir(parents=True, exist_ok=True)
            if not link.exists():
                shutil.copyfile(src / clip["path"], link)
        pcm, texts, seconds = [], [], 0.0
        for clip in rest:
            with wave.open(str(src / clip["path"])) as w:
                if (w.getframerate(), w.getnchannels(), w.getsampwidth()) != (16000, 1, 2):
                    continue
                pcm.append(w.readframes(w.getnframes()))
            texts.append(clip["text"])
            seconds += clip["duration_seconds"]
            if seconds >= file_seconds:
                break
        joined = out / "audio/file.wav"
        joined.parent.mkdir(parents=True, exist_ok=True)
        spoken, spoken_texts, length, kept = [], [], 0.0, 0
        for clip in short:
            with wave.open(str(out / clip["path"])) as w:
                spoken.append(w.readframes(w.getnframes()))
            spoken_texts.append(clip["text"])
            length += clip["duration_seconds"]
            if not kept and length >= DICTATION_SHORT_S:
                kept = len(spoken)
            if length >= dictation_seconds:
                break
        with wave.open(str(dictation_short), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(16000)
            w.writeframes(b"".join(spoken[: kept or len(spoken)]))
        with wave.open(str(dictation), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(16000)
            w.writeframes(b"".join(spoken))
        with wave.open(str(dictation_long), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(16000)
            w.writeframes(trim_silence_end(b"".join(spoken)))
        with wave.open(str(joined), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(16000)
            w.writeframes(b"".join(pcm))
        entry = {
            **short[0],
            "id": "perf-file",
            "path": "audio/file.wav",
            "text": " ".join(texts),
            "duration_seconds": round(seconds, 2),
            "category": "long-form",
        }
        entry["sha256"] = hashlib.sha256(joined.read_bytes()).hexdigest()
        head = {k: v for k, v in manifest.items() if k not in ("clips", "corpus_id")}
        sys.path.insert(0, str(REPO / "server/src"))
        from myna.testbed.corpus import stamp_corpus

        said = {
            **entry,
            "id": "perf-utterance",
            "path": "audio/dictation.wav",
            "text": " ".join(spoken_texts),
            "duration_seconds": round(length, 2),
            "category": "long-form",
            "sha256": hashlib.sha256(dictation.read_bytes()).hexdigest(),
        }
        for name, items in (
            (short_manifest, short),
            (long_manifest, [entry]),
            (utterance_manifest, [said]),
        ):
            name.write_text(json.dumps({**head, "clips": items}))
            stamp_corpus(name)
    return Corpus(
        short_manifest,
        long_manifest,
        dictation,
        dictation_short,
        utterance_manifest,
        dictation_long,
    )


# -- running ---------------------------------------------------------------------


def bench(
    python: str,
    src: Path,
    sock: Path,
    manifest: Path,
    out: Path,
    label: str,
    *flags: str,
    warm: bool = False,
) -> list[dict[str, Any]]:
    cmd = [
        python,
        "-m",
        "myna.benchmarker",
        "bench",
        "--socket",
        str(sock),
        "--manifest",
        str(manifest),
        "--label",
        label,
        "--out",
        str(out),
        *flags,
    ]
    r = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        cmd, env={**os.environ, "PYTHONPATH": str(src)}, capture_output=True, text=True
    )
    if r.returncode != 0 and not warm:
        raise RuntimeError(
            f"bench failed ({r.returncode}):\n{r.stdout[-1500:]}\n{r.stderr[-1500:]}"
        )
    return [json.loads(line) for line in out.read_text().splitlines() if line.strip()]


def journey(
    name: str,
    server: Server,
    python: str,
    bench_src: Path,
    manifests: Corpus,
    repeats: int,
) -> dict[str, float]:
    manifest = {"file": manifests.file, "streaming-long": manifests.utterance}.get(
        name, manifests.short
    )
    streaming = name in ("streaming", "streaming-long")
    flags = ["--realtime", "--streaming"] if streaming else []
    scratch = server.dir
    bench(
        python,
        bench_src,
        server.socket,
        manifests.short,
        scratch / "warm.jsonl",
        f"warm/{name}",
        *flags,
        "--budget-seconds",
        "60",
        warm=True,
    )
    reps = []
    for i in range(repeats):
        perf = Perf(server.proc.pid)
        cpu0 = cpu_seconds(server.cg)
        t0 = time.perf_counter()
        rows = bench(
            python,
            bench_src,
            server.socket,
            manifest,
            scratch / f"{name}-{i}.jsonl",
            f"perf/{name}",
            *flags,
        )
        wall = time.perf_counter() - t0
        cpu = cpu_seconds(server.cg) - cpu0
        counts = perf.stop()
        key = "time_to_terminal" if name == "file" else "finalize_latency"
        lat = [r[key] for r in rows if r.get(key) is not None]
        if not lat:
            raise RuntimeError(f"{name}: no latency in the rows")
        reps.append(
            {
                "latencies": lat,
                "audio_s": sum(r["audio_seconds"] for r in rows),
                "cpu_s": cpu,
                "instructions": counts["instructions"],
                "context_switches": counts.get("context-switches", 0.0),
                "voluntary_switches": counts["voluntary_switches"],
                "involuntary_switches": counts["involuntary_switches"],
                "wall_s": wall if name != "file" else statistics.median(lat),
                "wer": statistics.mean(r["wer"] for r in rows),
            }
        )
        print(
            f"  {name} {i + 1}/{repeats}: median {statistics.median(lat):.3f}s,"
            f" cpu {cpu:.1f}s over {reps[-1]['audio_s']:.0f}s of audio,"
            f" switches/s {reps[-1]['context_switches'] / reps[-1]['audio_s']:.1f}"
            f" (voluntary {reps[-1]['voluntary_switches'] / reps[-1]['audio_s']:.1f})",
            flush=True,
        )
    result = summarise(reps, server.anon_peak_mb())
    result["wer"] = statistics.mean(r["wer"] for r in reps)
    return result


def transcribe(
    server: Server, binaries: Path, clip: Path, audio_s: float, repeats: int
) -> dict[str, float]:
    """``myna transcribe`` on the long clip, the core in its own process: the
    CLI's CPU, instructions and peak memory come from its rusage and perf
    stat, the server's from its scope."""
    config = server.dir / "config"
    config.mkdir(exist_ok=True)
    env = {**os.environ, "MYNA_CONFIG_DIR": str(config)}

    def once() -> dict[str, Any]:
        stats = Path(tempfile.mkstemp(suffix=".perf")[1])
        out = server.dir / "transcribe.json"
        perf = Perf(server.proc.pid)
        cpu0 = cpu_seconds(server.cg)
        t0 = time.perf_counter()
        with out.open("w") as fp:
            proc = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
                [  # noqa: S607 - PATH tool of the measured machine; approval in lint-suppressions.toml
                    "perf",
                    "stat",
                    "-x,",
                    "-e",
                    "instructions,context-switches",
                    "-o",
                    str(stats),
                    "--",
                    str(binaries / "myna"),
                    "transcribe",
                    str(clip),
                    "--provider-dir",
                    str(server.dir),
                    "--json",
                ],
                env=env,
                stdout=fp,
                stderr=subprocess.DEVNULL,
            )
            _, status, usage = os.wait4(proc.pid, 0)
        wall = time.perf_counter() - t0
        cpu = cpu_seconds(server.cg) - cpu0
        counts = perf.stop()
        client = parse_perf(stats.read_text())
        stats.unlink()
        if status != 0:
            raise RuntimeError(f"myna transcribe exited {status}: {out.read_text()[:500]}")
        said = json.loads(out.read_text())
        if len(said["text"].split()) < audio_s / 3:
            raise RuntimeError(f"myna transcribe heard too little: {said['text'][:200]}")
        return {
            "latencies": [wall],
            "audio_s": audio_s,
            "cpu_s": cpu,
            "instructions": counts["instructions"],
            "context_switches": counts.get("context-switches", 0.0),
            "voluntary_switches": counts["voluntary_switches"],
            "wall_s": wall,
            "client_cpu_s": usage.ru_utime + usage.ru_stime,
            "client_instructions": client["instructions"],
            "client_context_switches": client.get("context-switches", 0.0),
            "client_memory_mb": usage.ru_maxrss / 1024,
            "wer": 0.0,
        }

    once()
    reps = []
    for i in range(repeats):
        reps.append(once())
        print(
            f"  transcribe {i + 1}/{repeats}: {reps[-1]['wall_s']:.2f}s"
            f" for {audio_s:.0f}s of audio,"
            f" cli cpu {reps[-1]['client_cpu_s']:.2f}s, server cpu {reps[-1]['cpu_s']:.1f}s",
            flush=True,
        )
    return summarise(reps, server.anon_peak_mb())


def dictation(
    name: str, server: Server, binaries: Path, clip: Path, repeats: int, keep: Path | None = None
) -> dict[str, float]:
    """Sessions through the built daemon, run by dev/perf_session.py inside
    dev/gated-tests.sh's private desktop services."""
    cmd = [
        str(HERE / "gated-tests.sh"),
        sys.executable,
        str(HERE / "perf_session.py"),
        "--daemon",
        str(binaries / "myna-desktop"),
        "--provider-dir",
        str(server.dir),
        "--server-pid",
        str(server.proc.pid),
        "--server-log",
        str(server.dir / "server.log"),
        "--clip",
        str(clip),
        "--repeats",
        str(repeats),
        "--real-runtime",
        os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}"),
        *(["--keep", str(keep / name)] if keep else []),
    ]
    out, err = server.dir / "session.out", server.dir / "session.err"
    with out.open("w") as o, err.open("w") as e:
        proc = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            cmd,
            env={**os.environ, "PYTHONPATH": str(HERE)},
            stdout=o,
            stderr=e,
            start_new_session=True,
        )
        try:
            code = proc.wait(SESSION_TIMEOUT_S)
        except subprocess.TimeoutExpired:
            code = None
        finally:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGKILL)
    lines = [x for x in out.read_text().splitlines() if x.startswith("{")]
    if code != 0 or not lines:
        raise RuntimeError(
            f"{name} failed ({'timed out' if code is None else code}):\n"
            f"{out.read_text()[-1500:]}\n{err.read_text()[-2500:]}"
        )
    reps = json.loads(lines[-1])["reps"]
    if keep:
        (keep / name).mkdir(parents=True, exist_ok=True)
        shutil.copyfile(server.dir / "server.log", keep / name / "server.log")
    for i, rep in enumerate(reps):
        print(
            f"  {name} {i + 1}/{len(reps)}: stop to text {rep['latencies'][0]:.3f}s,"
            f" daemon cpu {rep['client_cpu_s']:.1f}s, server cpu {rep['cpu_s']:.1f}s"
            + (
                f", detector {'ran' if rep['listened'] else 'skipped'}" if "listened" in rep else ""
            ),
            flush=True,
        )
    return {**summarise(reps, server.anon_peak_mb()), **by_mode(reps)}


def by_mode(reps: list[dict[str, Any]]) -> dict[str, float]:
    """A session that ran the language detector costs twice one that did not,
    and the rest schedule decides which, so the two are judged apart: the
    schedule is deterministic, a median over both is not."""
    out: dict[str, float] = {}
    if not all("listened" in r for r in reps):
        return out
    out["listened_share"] = sum(r["listened"] for r in reps) / len(reps)
    for mode, wanted in (("listened", 1.0), ("skipped", 0.0)):
        group = [r for r in reps if r["listened"] == wanted]
        if group:
            out[f"latency_median_{mode}"] = statistics.median(r["latencies"][0] for r in group)
            out[f"session_cpu_s_{mode}"] = statistics.median(r["cpu_s"] for r in group)
    return out


def binaries(tree: Path, given: Path | None) -> Path:
    """The release ``myna`` and ``myna-desktop`` of the tree, built when absent."""
    target = given or Path(os.environ.get("CARGO_TARGET_DIR", tree / "client/target")) / "release"
    if not all((target / b).exists() for b in ("myna", "myna-desktop")):
        cargo = shutil.which("cargo") or "cargo"
        subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [cargo, "build", "--release", "-q", "-p", "myna-cli", "-p", "myna-desktop"],
            cwd=tree / "client",
            check=True,
        )
    return target


def long_clip(manifest: Path) -> Path:
    return manifest.parent / json.loads(manifest.read_text())["clips"][0]["path"]


def long_seconds(manifest: Path) -> float:
    return json.loads(manifest.read_text())["clips"][0]["duration_seconds"]


def preflight(python: str, src: Path) -> bool:
    r = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [python, "-m", "myna.benchmarker", "check", "--sweep"],
        env={**os.environ, "PYTHONPATH": str(src)},
        capture_output=True,
        text=True,
    )
    sys.stdout.write(r.stdout + r.stderr)
    return r.returncode == 0


def git_rev(tree: Path) -> str:
    git = shutil.which("git") or "git"
    r = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [git, "-C", str(tree), "rev-parse", "--short", "HEAD"], capture_output=True, text=True
    )
    return r.stdout.strip() or "unknown"


def verdict(row: dict[str, Any]) -> str:
    if not row["breaches"]:
        return "ok"
    return "red: " + html.escape("; ".join(row["breaches"]))


def report(history: Path, out: Path) -> None:
    rows = [json.loads(x) for x in history.read_text().splitlines() if x.strip()][-30:]
    cells = []
    for row in rows:
        cells.append(
            f"<tr><th>{html.escape(row['when'][:16])}</th><td>{html.escape(row['label'])}</td>"
            + "".join(
                f"<td>{row['metrics'].get(j, {}).get(m, float('nan')):.4g}</td>"
                for j, m in (
                    ("streaming", "latency_median"),
                    ("streaming", "instructions_per_audio_s"),
                    ("batch", "latency_median"),
                    ("batch", "instructions_per_audio_s"),
                    ("file", "rtf"),
                    ("file", "instructions_per_audio_s"),
                    ("dictation-streaming", "latency_median"),
                    ("dictation-batch", "latency_median"),
                    ("dictation-batch-long", "latency_median"),
                    ("transcribe", "rtf"),
                )
                if j in row["metrics"]
            )
            + f"<td>{verdict(row)}</td></tr>"
        )
    out.write_text(
        "<!doctype html><meta charset=utf-8><title>Myna perf gate</title>"
        "<style>body{font:14px sans-serif}td,th{padding:2px 8px;text-align:right}</style>"
        "<h1>Myna perf gate, chug</h1><table><tr><th>when</th><td>label</td>"
        "<td>stream med s</td><td>stream instr/s</td><td>batch med s</td><td>batch instr/s</td>"
        "<td>file rtf</td><td>file instr/s</td><td>dict stream med s</td>"
        "<td>dict batch med s</td><td>transcribe rtf</td><td>verdict</td></tr>"
        + "".join(cells)
        + "</table>"
    )


def dictation_manifest(name: str, manifests: Any) -> Path:
    """The utterance a dictation journey speaks: the short clip never meets a cut,
    and the long one ends with its last word so the stop cannot meet one."""
    if name == "dictation-batch":
        return manifests.dictation_short
    if name == "dictation-batch-long":
        return manifests.dictation_long
    return manifests.dictation


def measure(
    name: str, server: Server, args: argparse.Namespace, bins: Any, manifests: Any, bench_src: Path
) -> dict[str, float]:
    """One journey's metrics, by what kind of journey it is."""
    server.reset_anon_peak()
    if name.startswith("dictation"):
        return dictation(
            name,
            server,
            bins,
            dictation_manifest(name, manifests),
            args.session_repeats,
            args.keep_logs,
        )
    if name == "transcribe":
        return transcribe(
            server,
            bins,
            long_clip(manifests.file),
            long_seconds(manifests.file),
            max(args.repeats, TRANSCRIBE_REPEATS),
        )
    return journey(name, server, args.python, bench_src, manifests, args.repeats)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--tree", type=Path, default=REPO, help="checkout whose server is measured")
    ap.add_argument("--python", default=sys.executable, help="python with the server's deps")
    ap.add_argument("--model", type=Path, default=CACHE / "models/parakeet-tdt-0.6b-v3-int8")
    ap.add_argument(
        "--guard-model",
        type=Path,
        default=CACHE / "models/whisper-base-lid-onnx",
        help="the language guard's detector, or 'none' to measure without it",
    )
    ap.add_argument(
        "--corpus",
        type=Path,
        default=Path("corpus/perf-src"),
        help="a FLEURS en_us manifest dir, from myna-bench download-corpus"
        " --preset fleurs-test:en_us --out DIR",
    )
    ap.add_argument("--device", choices=("cpu", "cuda"), default="cpu", help="the server's device")
    ap.add_argument(
        "--serve",
        choices=("journey", "streaming"),
        default="journey",
        help="journey: a batch journey gets a batch server; streaming: one streaming server"
        " serves every journey, as the product runs it (batch sessions commit at the end)",
    )
    ap.add_argument("--clips", type=int, default=20)
    ap.add_argument("--file-seconds", type=float, default=300.0)
    ap.add_argument("--repeats", type=int, default=3)
    ap.add_argument("--session-repeats", type=int, default=16, help="dictation sessions per mode")
    ap.add_argument("--keep-logs", type=Path, help="keep the daemon log and session timelines here")
    ap.add_argument("--bin-dir", type=Path, help="release myna and myna-desktop, else built")
    ap.add_argument("--journeys", default=",".join(JOURNEYS))
    ap.add_argument("--baseline", type=Path, default=HERE / "perf-baseline-chug.json")
    ap.add_argument("--history", type=Path, default=Path("results/perf-history.jsonl"))
    ap.add_argument("--label", default="")
    ap.add_argument("--rev", default="", help="the tree's revision when it is a copy without .git")
    ap.add_argument("--update-baseline", action="store_true")
    ap.add_argument(
        "--no-baseline-check", action="store_true", help="measure only (make profile): never judge"
    )
    ap.add_argument("--no-preflight", action="store_true")
    ap.add_argument("--result", type=Path, help="write the verdict here as JSON (for nightly.py)")
    ap.add_argument(
        "--metrics-out",
        type=Path,
        help="with --no-baseline-check: each journey's metrics as JSON, for dev/ab_report.py",
    )
    args = ap.parse_args(argv)

    tree = args.tree.resolve()
    rev = args.rev or git_rev(tree)
    bench_src = REPO / "server/src"
    guard = guard_stamp(args.guard_model)
    host = socketlib.gethostname()
    pin = pin_to_l3()

    def result(status: str, code: int, **extra: Any) -> int:
        if args.result:
            args.result.parent.mkdir(parents=True, exist_ok=True)
            payload = {
                "status": status,
                "when": time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()),
                "host": host,
                "rev": rev,
                "guard": guard,
                **extra,
            }
            args.result.write_text(json.dumps(payload, indent=2) + "\n")
        return code

    if not args.no_preflight and not preflight(args.python, bench_src):
        print("perf-gate: this machine is not fit to benchmark on; not judging", file=sys.stderr)
        return result(
            "refused", 3, reason="the machine is not fit to benchmark on: governor or load"
        )
    work = CACHE / "perf-gate"
    manifests = corpus(
        args.corpus,
        work / f"corpus-{args.clips}-{int(args.file_seconds)}",
        args.clips,
        args.file_seconds,
    )
    wanted = args.journeys.split(",")
    bins = binaries(tree, args.bin_dir) if set(wanted) & CLIENT_JOURNEYS else args.bin_dir
    current: dict[str, dict[str, float]] = {}
    streaming_names = ["streaming", "streaming-long", "dictation-streaming"]
    batch_names = ["batch", "file", "dictation-batch", "dictation-batch-long", "transcribe"]
    groups = (
        [(True, [*streaming_names, *batch_names])]
        if args.serve == "streaming"
        else [(True, streaming_names), (False, batch_names)]
    )
    for mode, names in groups:
        names = [n for n in names if n in wanted]
        if not names:
            continue
        print(
            f"perf-gate: server {'streaming' if mode else 'batch'} from {tree} ({rev})",
            flush=True,
        )
        server = Server(
            tree,
            args.python,
            args.model,
            args.guard_model,
            streaming=mode,
            extra=("--device", args.device),
        )
        try:
            for name in names:
                current[name] = measure(name, server, args, bins, manifests, bench_src)
        finally:
            server.stop()
    if args.no_baseline_check:
        if args.metrics_out:
            args.metrics_out.parent.mkdir(parents=True, exist_ok=True)
            args.metrics_out.write_text(
                json.dumps({"rev": rev, "label": args.label, "metrics": current}, indent=2) + "\n"
            )
        for journey_name, metrics in current.items():
            print(journey_name, json.dumps(metrics, sort_keys=True))
        return 0
    baseline_file = json.loads(args.baseline.read_text()) if args.baseline.exists() else {}
    if baseline_file and not args.update_baseline and baseline_file.get("host") != host:
        reason = f"the baseline is {baseline_file.get('host')}'s; numbers do not carry over"
        print(f"perf-gate: {reason}", file=sys.stderr)
        return result("refused", 3, reason=reason)
    if (
        baseline_file
        and not args.update_baseline
        and baseline_file.get("memory_metric") != MEMORY_METRIC
    ):
        reason = (
            f"the baseline's memory rows are {baseline_file.get('memory_metric')!r}, this run's"
            f" are {MEMORY_METRIC!r}: re-measure the baseline (--update-baseline) on a good build"
        )
        print(f"perf-gate: {reason}", file=sys.stderr)
        return result("refused", 3, reason=reason)
    if baseline_file and not args.update_baseline and baseline_file.get("pin", "") != pin:
        reason = (
            f"the baseline was measured on CPUs {baseline_file.get('pin', '') or 'unpinned'},"
            f" this run on {pin or 'unpinned'}: the same code costs different cycles on each L3;"
            " re-measure the baseline (--update-baseline) on a good build"
        )
        print(f"perf-gate: {reason}", file=sys.stderr)
        return result("refused", 3, reason=reason)
    baseline_guard = baseline_file.get("guard")
    if baseline_guard and baseline_guard != guard and not args.update_baseline:
        reason = (
            f"the baseline was measured with the language guard {baseline_guard}, this run"
            f" with {guard}: a model change is not code drift; re-measure the baseline"
            " (--update-baseline) on a good build"
        )
        print(f"perf-gate: {reason}", file=sys.stderr)
        return result("refused", 3, reason=reason, baseline_guard=baseline_guard)
    found = [] if args.update_baseline else breach_list(current, baseline_file.get("metrics", {}))
    breaches = [describe(b) for b in found]
    old_rows = (
        [json.loads(x) for x in args.history.read_text().splitlines() if x.strip()]
        if args.history.exists()
        else []
    )
    green = last_green(old_rows, host, rev) if breaches else None
    record = {
        "when": time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()),
        "host": host,
        "rev": rev,
        "label": args.label or rev,
        "guard": guard,
        "pin": pin,
        "baseline_rev": baseline_file.get("rev"),
        "verdict": "red" if breaches else "ok",
        "metrics": current,
        "breaches": breaches,
    }
    args.history.parent.mkdir(parents=True, exist_ok=True)
    with args.history.open("a") as fp:
        fp.write(json.dumps(record) + "\n")
    report(args.history, args.history.with_name("perf-trend.html"))
    for journey_name, metrics in current.items():
        print(
            journey_name
            + ": "
            + ", ".join(f"{k} {v:.4g}" for k, v in metrics.items() if k in THRESHOLDS)
        )
    if args.update_baseline:
        args.baseline.write_text(
            json.dumps(
                {
                    "host": record["host"],
                    "rev": record["rev"],
                    "when": record["when"],
                    "guard": guard,
                    "pin": pin,
                    "memory_metric": MEMORY_METRIC,
                    "metrics": current,
                },
                indent=2,
            )
            + "\n"
        )
        print(f"perf-gate: baseline written to {args.baseline}")
        return result("baseline", 0)
    if not baseline_file:
        print(
            "perf-gate: no baseline yet; run with --update-baseline on a good build",
            file=sys.stderr,
        )
        return result("refused", 0, reason="no baseline yet")
    note = "" if baseline_guard else "the baseline does not record its language guard"
    if note:
        print(f"perf-gate: warning: {note}", file=sys.stderr)
    if breaches:
        span = f"{green}..{rev}" if green else None
        print("perf-gate: RED")
        for b in breaches:
            print("  " + b)
        print(
            f"perf-gate: first bad range {span} (git log {span})"
            if span
            else "perf-gate: no earlier green run in the history to bound the range"
        )
        return result(
            "red",
            1,
            baseline_rev=baseline_file.get("rev"),
            breaches=found,
            last_green=green,
            first_bad_range=span,
            note=note,
        )
    print("perf-gate: within thresholds")
    return result("ok", 0, baseline_rev=baseline_file.get("rev"), note=note)


if __name__ == "__main__":
    sys.exit(main())
