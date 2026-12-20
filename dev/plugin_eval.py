#!/usr/bin/env python3
"""Score a text plugin on recorded (or synthetic) speech, per speech model.

    PYTHONPATH=server/src python3 dev/plugin_eval.py \\
        text-snap/evals/punctuation/spoken-punctuation-en-GB.md \\
        --audio ~/.cache/myna/evals/spoken-punctuation-en-GB/charles \\
        --speech parakeet=/var/snap/myna-parakeet/common/share/provider/myna.sock \\
        --speech whisper=/var/snap/myna-whisper/common/share/provider/myna.sock \\
        --text-bin target/release/myna-text --text-models client/myna-text/data/builtin

Each case's WAV (`NN.wav` in --audio) goes to every speech socket; the
transcript goes to the real myna-text provider (`--text-socket`, or one the
runner starts from `--text-bin`/`--text-models`) with the case's options; the
typed text is scored against `golden`. `--drop-group G` runs the provider on
a copy of the tables without group G, to show a regression moves the score.
`--oracle` skips audio and speech: it feeds each prompt as an ideal speech
model would write it, which checks the golden outputs against the step.
Format and rules: `.kb/plugin-evals.md`.
"""

from __future__ import annotations

import argparse
import asyncio
import ctypes
import hashlib
import json
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

CASE = re.compile(r"```case\n(.*?)```", re.S)
SETUP = re.compile(r"```setup\n(.*?)```", re.S)
FIELDS = ("id", "tags", "options", "prompt", "golden")
UNBEATEN = ("false-friend", "literal")


@dataclass
class Case:
    id: str
    tags: list[str]
    options: str
    prompt: str
    golden: str


def _fields(block: str) -> dict[str, str]:
    out = {}
    for line in block.strip("\n").split("\n"):
        key, _, value = line.partition(": ")
        out[key] = value
    return out


def parse(text: str) -> tuple[dict[str, str], list[Case]]:
    """The setup block and the cases of an eval file."""
    setup = _fields(SETUP.search(text).group(1)) if SETUP.search(text) else {}
    cases = []
    for block in CASE.findall(text):
        f = _fields(block)
        if tuple(f) != FIELDS:
            raise ValueError(f"case fields {tuple(f)} are not {FIELDS}")
        cases.append(
            Case(
                f["id"],
                [t.strip() for t in f["tags"].split(",")],
                f["options"],
                f["prompt"],
                f["golden"].replace("\\n", "\n"),
            )
        )
    ids = [c.id for c in cases]
    if len(set(ids)) != len(ids):
        raise ValueError("duplicate case ids")
    return setup, cases


def options_for(setup: dict[str, str], name: str) -> dict[str, str]:
    spec = setup.get(f"options.{name}")
    if spec is None:
        raise ValueError(f"setup has no options.{name}")
    pairs = (p.split("=", 1) for p in spec.split(" | ") if p)
    return {k.strip(): v.strip() for k, v in pairs}


def edit_distance(a: str, b: str) -> int:
    """Character Levenshtein distance."""
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        cur = [i]
        for j, cb in enumerate(b, 1):
            cur.append(min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (ca != cb)))
        prev = cur
    return prev[-1]


def phrases(conf: str) -> list[str]:
    """What a person says in a commands table, longest first."""
    found, section = [], ""
    for raw in conf.splitlines():
        line = raw.strip()
        if line.startswith("["):
            section = line.strip("[]")
        elif (
            section not in ("meta", "examples", "literal")
            and "=" in line
            and not line.startswith("#")
        ):
            found.append(line.split("=", 1)[0].strip())
    return sorted(set(found), key=lambda p: (-len(p), p))


def pieces(prompt: str, said: list[str]) -> list[str]:
    """The prompt cut around each command phrase, which stand apart."""
    if not said:
        return [prompt]
    pattern = r"\b(" + "|".join(re.escape(p) for p in said) + r")\b"
    return [p.strip() for p in re.split(pattern, prompt, flags=re.I) if p.strip()]


def ideal_text(prompt: str, said: list[str]) -> str:
    """What a speech model that marks every beat would write."""
    text = ", ".join(pieces(prompt, said))
    return text[:1].upper() + text[1:] + "."


class Provider:
    """A myna-text-v1 provider over its socket."""

    def __init__(self, path: str, setup: dict[str, str]) -> None:
        self.path, self.setup = path, setup

    def run(self, text: str, options: dict[str, str]) -> str:
        call = {
            "op": "run",
            "model": self.setup["model"],
            "task": self.setup["task"],
            "params": {"language": self.setup["language"]},
            "options": options,
            "text": text,
            "deadline_ms": 10000,
        }
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(15)
            s.connect(self.path)
            s.sendall(json.dumps(call).encode() + b"\n")
            reply = json.loads(s.makefile().readline())
        if "text" not in reply:
            raise RuntimeError(f"provider refused: {reply}")
        return reply["text"]


async def transcribe(sock: str, wav: Path, language: str) -> str:
    from myna.core import SessionConfig, WsUnixClient
    from myna.testbed import Harness, WavFileSource
    from myna.testbed.adapter import Candidate

    source = WavFileSource(wav, realtime=False)
    record = await Harness().run(
        client=WsUnixClient(Path(sock)),
        candidate=Candidate(model="?", engine="remote", streaming_strategy="?"),
        source=source,
        config=SessionConfig(audio_format=source.format, language=language),
        on_event=lambda _event: None,
    )
    for te in record.events:
        if te.event.type == "transcription.error":
            code, msg = te.event.code, te.event.message
            raise RuntimeError(f"{wav.name} on {sock}: {code}: {msg}")
    return record.transcript


def transcript(cache: dict, sock: str, wav: Path, language: str) -> str:
    """The speech model's text, kept by the audio's hash so a rescore is free."""
    key = hashlib.sha256(wav.read_bytes()).hexdigest()
    if key not in cache:
        cache[key] = asyncio.run(transcribe(sock, wav, language))
    return cache[key]


def score(golden: str, got: str) -> dict:
    """A closing full stop the golden lacks after a word is the speech model's
    habit, not the step's, and is not held against the step."""
    if got.endswith(".") and golden[-1:].isalnum():
        got = got[:-1]
    return {"exact": got == golden, "dist": edit_distance(golden, got)}


def split_itn(rows: list[dict]) -> tuple[list[dict], list[dict]]:
    """The rows of the step's own cases and of the `itn` ones, whose golden
    depends on how the speech model writes numbers, times and dates."""
    return [r for r in rows if not r["itn"]], [r for r in rows if r["itn"]]


def summarize(rows: list[dict], golden_len: int | None = None) -> dict:
    if golden_len is None:
        golden_len = sum(r["golden_len"] for r in rows)
    n = len(rows)
    return {
        "n": n,
        "exact": sum(r["exact"] for r in rows),
        "dist": sum(r["dist"] for r in rows),
        "cer": sum(r["dist"] for r in rows) / max(golden_len, 1),
    }


def drop_group(models: Path, group: str, into: Path) -> Path:
    """A copy of the model tables with `[group]` removed from every conf."""
    shutil.copytree(models, into / "models")
    for conf in (into / "models").rglob("*.conf"):
        out, skipping = [], False
        for line in conf.read_text().splitlines():
            if line.startswith("["):
                skipping = line.strip() == f"[{group}]"
            if line.startswith("default") and "=" in line:
                names = line.split("=", 1)[1].split()
                line = "default = " + " ".join(n for n in names if n != group)
            if not skipping:
                out.append(line)
        conf.write_text("\n".join(out) + "\n")
    return into / "models"


def die_with_parent() -> None:
    """The kernel kills the child even when we are killed before `finally`."""
    pr_set_pdeathsig = 1
    ctypes.CDLL(None).prctl(pr_set_pdeathsig, signal.SIGKILL)


def start_provider(binary: str, models: Path, sock: Path) -> subprocess.Popen:
    proc = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [binary, "--socket", str(sock), "--models", str(models)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        preexec_fn=die_with_parent,
    )
    for _ in range(100):
        if sock.exists():
            return proc
        time.sleep(0.05)
    proc.kill()
    proc.wait()
    raise SystemExit("the text provider did not come up")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("eval_file", type=Path)
    ap.add_argument("--audio", type=Path, help="directory of NN.wav, one per case id")
    ap.add_argument("--speech", action="append", default=[], metavar="NAME=SOCKET")
    ap.add_argument("--text-socket")
    ap.add_argument("--text-bin")
    ap.add_argument("--text-models", type=Path)
    ap.add_argument("--drop-group", help="regression: run without this group of the tables")
    ap.add_argument("--oracle", action="store_true", help="ideal speech text, no audio")
    ap.add_argument("--label", default="", help="a note stored with every result row")
    ap.add_argument("--out", type=Path, help="append one JSON line per case and system")
    ap.add_argument("-v", "--verbose", action="store_true", help="show every miss")
    args = ap.parse_args()

    setup, cases = parse(args.eval_file.read_text())
    speeches = dict(s.split("=", 1) for s in args.speech)
    if not args.oracle and not (args.audio and speeches):
        ap.error("give --audio and at least one --speech, or --oracle")

    tmp = Path(tempfile.mkdtemp(prefix="plugin-eval-"))
    proc = None
    try:
        sock = args.text_socket
        if not sock:
            if not (args.text_bin and args.text_models):
                ap.error("give --text-socket, or --text-bin and --text-models")
            models = args.text_models
            if args.drop_group:
                models = drop_group(models, args.drop_group, tmp)
            sock = str(tmp / "text.sock")
            proc = start_provider(args.text_bin, models, Path(sock))
        elif args.drop_group:
            ap.error("--drop-group needs --text-bin and --text-models")
        provider = Provider(sock, setup)
        said = phrases((args.eval_file.parent / setup["commands"]).read_text())

        systems = {"oracle": None} if args.oracle else speeches
        report = []
        for name, speech in systems.items():
            cache_file = (args.audio or tmp) / f".transcripts-{name}.json"
            cache = json.loads(cache_file.read_text()) if cache_file.exists() else {}
            rows, raw_rows = [], []
            for case in cases:
                beats = [] if set(case.tags) & set(UNBEATEN) else said
                if args.oracle and ("itn" in case.tags or not pieces(case.prompt, beats)[1:]):
                    continue
                if args.oracle:
                    heard = ideal_text(case.prompt, beats)
                else:
                    wav = args.audio / f"{case.id}.wav"
                    if not wav.exists():
                        continue
                    heard = transcript(cache, speech, wav, setup["language"])
                typed = provider.run(heard, options_for(setup, case.options))
                info = {"itn": "itn" in case.tags, "golden_len": len(case.golden)}
                rows.append({**score(case.golden, typed), **info, "id": case.id, "typed": typed})
                raw_rows.append({**score(case.golden, heard), **info})
                if args.out:
                    with args.out.open("a") as f:
                        f.write(
                            json.dumps(
                                {
                                    "set": args.eval_file.stem,
                                    "system": name,
                                    "label": args.label,
                                    "drop_group": args.drop_group,
                                    "case": case.id,
                                    "itn": "itn" in case.tags,
                                    "heard": heard,
                                    "typed": typed,
                                    "golden": case.golden,
                                    **score(case.golden, typed),
                                }
                            )
                            + "\n"
                        )
                if args.verbose and not rows[-1]["exact"]:
                    print(f"[{name}] {case.id} {case.options}\n  heard : {heard!r}")
                    print(f"  typed : {typed!r}\n  golden: {case.golden!r}")
            if not args.oracle:
                cache_file.write_text(json.dumps(cache))
            report.append((name, rows, raw_rows))

        regress = f"  [without group {args.drop_group}]" if args.drop_group else ""
        print(f"\n{args.eval_file.stem}{regress} {args.label}")
        head = ("cases", "exact", "edit dist", "CER %", "no step: exact", "CER %")
        parts = (
            ("step cases (itn left out)", 0),
            ("itn cases (the speech model's numbers)", 1),
            ("all cases", None),
        )
        for label, which in parts:
            print(f"\n{label:36} " + " ".join(f"{h:>9}" for h in head))
            for name, rows, raw_rows in report:
                if which is None:
                    pick, raw = rows, raw_rows
                else:
                    pick, raw = split_itn(rows)[which], split_itn(raw_rows)[which]
                if not pick:
                    continue
                s, r = summarize(pick), summarize(raw)
                cells = (
                    s["n"],
                    f"{s['exact']}/{s['n']}",
                    s["dist"],
                    f"{100 * s['cer']:.1f}",
                    f"{r['exact']}/{r['n']}",
                    f"{100 * r['cer']:.1f}",
                )
                print(f"{name:36} " + " ".join(f"{c!s:>9}" for c in cells))
    finally:
        if proc:
            proc.terminate()
            proc.wait()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
