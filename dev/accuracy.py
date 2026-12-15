#!/usr/bin/env python3
"""Score the installed speech backends against their accuracy baselines.

    python3 dev/accuracy.py --bench "python3 myna-bench.pyz"   (or: make accuracy)

Each backend whose snap is installed and serving is sent the first FLEURS
test clips of its recommended languages over its own socket, as the Myna
client would, in the mode the daemon is configured for. The word or
character error rate per language is gated by dev/accuracy-ceilings.yaml,
which holds a ceiling per snap, model and language measured as a baseline
plus a margin. A breach names the backend, the language and the worst
clips. The corpus comes from the shared FLEURS cache, so nothing is
downloaded twice.

Exit 0 when every gated cell passes, 1 on a breach, 2 when nothing could be
scored.
"""

from __future__ import annotations

import argparse
import json
import re
import shlex
import subprocess
import sys
import time
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
# The FLEURS locale each language's clips are filed under (the smoke tier's).
LOCALES = {
    "en": "en_us",
    "de": "de_de",
    "fr": "fr_fr",
    "es": "es_419",
    "it": "it_it",
    "ru": "ru_ru",
    "zh": "cmn_hans_cn",
    "ja": "ja_jp",
    "ko": "ko_kr",
    "hi": "hi_in",
}
WORST_CLIPS = 3
BREACH = re.compile(r"^\s+(?P<label>\S+) (?P<language>\w+): (?:WER|CER) [\d.]+% > ")


class Backend:
    """One installed snap: where it listens, which model and mode it serves."""

    def __init__(self, snap: str, var_snap: Path = Path("/var/snap")) -> None:
        self.snap = snap
        self.socket = var_snap / snap / "common/share/provider/myna.sock"
        self.cli = f"{snap}.{snap.removeprefix('myna-')}"
        self.engine = ""
        self.model = ""
        self.streaming = False

    def probe(self) -> bool:
        """Whether this snap is installed and serving; fills in what it serves."""
        if not self.socket.exists():
            return False
        status = _capture([self.cli, "status"])
        if status is None:
            return False
        engine = re.search(r"^engine: (\S+)", status, re.M)
        model = re.search(r"^model:\s*\n\s+name: (\S+)", status, re.M)
        if not engine or not model:
            return False
        self.engine, self.model = engine.group(1), model.group(1)
        self.streaming = (_capture([self.cli, "get", "streaming"]) or "").strip() == "true"
        return True

    @property
    def label(self) -> str:
        mode = "streaming" if self.streaming else "batch"
        return f"{self.snap}/{self.engine}/{self.model}/{mode}"


def _capture(cmd: list[str]) -> str | None:
    try:
        done = subprocess.run(cmd, capture_output=True, text=True, timeout=30, check=False)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    except (OSError, subprocess.TimeoutExpired):
        return None
    return done.stdout if done.returncode == 0 else None


def worst_clips(results: Path, label: str, language: str) -> list[str]:
    """The clips of one row and language that scored worst, with what was heard."""
    rows = []
    for line in results.read_text(encoding="utf-8").splitlines():
        record = json.loads(line)
        if (
            record.get("label") == label
            and record.get("language") == language
            and not record.get("cold")
            and "wer" in record
        ):
            rows.append(record)
    metric = "cer" if language in {"zh", "ja", "ko", "yue"} else "wer"
    rows.sort(key=lambda r: r[metric], reverse=True)
    return [
        f"    {r['clip']}  {metric.upper()} {r[metric] * 100:.0f}%"
        f"  heard {r['transcript']!r}  expected {r['reference']!r}"
        for r in rows[:WORST_CLIPS]
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bench", default="python3 myna-bench.pyz", help="the myna-bench command")
    parser.add_argument("--ceilings", type=Path, default=HERE / "accuracy-ceilings.yaml")
    parser.add_argument("--out", type=Path, default=Path("results/accuracy"))
    parser.add_argument("--only", action="append", default=[], help="gate only this snap")
    parser.add_argument("--var-snap", type=Path, default=Path("/var/snap"), help=argparse.SUPPRESS)
    args = parser.parse_args()
    bench = shlex.split(args.bench)
    started = time.monotonic()

    baselines: dict[str, dict[str, dict[str, float]]] = yaml.safe_load(
        args.ceilings.read_text(encoding="utf-8")
    )
    plan: list[tuple[Backend, dict[str, float]]] = []
    for snap, models in baselines.items():
        if args.only and snap not in args.only:
            continue
        backend = Backend(snap, args.var_snap)
        if not backend.probe():
            print(f"{snap}: not installed or not serving, skipped")
        elif backend.model not in models:
            print(f"{snap}: serves {backend.model}, which has no baseline in {args.ceilings.name}")
        else:
            plan.append((backend, models[backend.model]))
    if not plan:
        print("no installed backend has a baseline: nothing was scored", file=sys.stderr)
        return 2

    args.out.mkdir(parents=True, exist_ok=True)
    results = args.out / "accuracy.jsonl"
    for stale in args.out.glob("accuracy*.jsonl*"):
        stale.unlink()
    languages = sorted({lang for _, ceilings in plan for lang in ceilings})
    locales = ",".join(LOCALES[lang] for lang in languages)
    corpus = args.out / f"corpus-{locales.replace(',', '-')}"
    subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [*bench, "download-corpus", "--preset", f"fleurs-smoke:{locales}", "--out", str(corpus)],
        check=True,
        stdout=subprocess.DEVNULL,
    )

    gate: dict[str, dict[str, float]] = {}
    for backend, ceilings in plan:
        gate[backend.snap] = ceilings
        began = time.monotonic()
        for language in ceilings:
            cmd = [
                *bench,
                "bench",
                "--socket",
                str(backend.socket),
                "--manifest",
                str(corpus / "manifest.json"),
                "--category",
                LOCALES[language],
                "--label",
                backend.label,
                "--out",
                str(results),
            ]
            if backend.streaming:
                cmd.append("--streaming")
            done = subprocess.run(cmd, capture_output=True, text=True, check=False)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            if done.returncode:
                print(f"  {language}: {(done.stderr or done.stdout).strip()}", file=sys.stderr)
        elapsed = time.monotonic() - began
        print(f"{backend.label}: {', '.join(ceilings)} in {elapsed:.0f} s", flush=True)
    gate_file = args.out / "ceilings.yaml"
    gate_file.write_text(yaml.safe_dump(gate), encoding="utf-8")

    summary = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [
            *bench,
            "summarize",
            "--in",
            str(results),
            "--no-ci",
            "--by-category",
            "--gate",
            str(gate_file),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    print(summary.stdout)
    if summary.stderr:
        print(summary.stderr, file=sys.stderr)
    for line in summary.stdout.splitlines():
        if match := BREACH.match(line):
            print(f"worst clips of {match['label']} {match['language']}:")
            print("\n".join(worst_clips(results, match["label"], match["language"])))
    print(f"scored {len(plan)} backend(s) in {time.monotonic() - started:.0f} s")
    return 1 if summary.returncode else 0


if __name__ == "__main__":
    sys.exit(main())
