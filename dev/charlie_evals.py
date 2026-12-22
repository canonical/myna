#!/usr/bin/env python3
"""Charlie evals: Charles' own voice, each clip with the text it should give.

    dev/charlie_evals.py add 1797003850 "Myna is a speech to text application." \\
        --note "reads Minya" --expect-fail myna-parakeet="reads Minya"
    dev/charlie_evals.py add ~/take.wav "Hello PipeWire." --vocabulary PipeWire
    dev/charlie_evals.py run [--backend myna-parakeet] [--case ID]
    dev/charlie_evals.py mark ID BACKEND "why" | unmark ID BACKEND
    dev/charlie_evals.py score TYPED.json     # {case: {backend: typed text}}

`add` takes a past dictation by its history time (Past dictations keeps the
audio beside history.jsonl while Keep a Record is on) or any 16-bit WAV, and
records it with the golden text, the language (the dictation's own, else
en), the vocabulary in force (the keyfile's, unless given), a note and the
date. `run` sends every case to every speech backend installed on this
machine, with that language and vocabulary, and prints a verdict per case
and backend, the word diff of each miss and totals per backend. A case
known to fail on a backend is marked: it reports XFAIL and lets the run
pass, and the day it passes it reports XPASS and fails the run until the
mark is removed.

The corpus is private: recordings of a person. It lives outside the
repository, in $MYNA_CHARLIE_EVALS (default ~/myna-charlie-evals), and never
goes into git or a release. Without it `run` says SKIPPED and exits 0.
Format and rules: server/.kb/charlie-evals.md.
"""

from __future__ import annotations

import argparse
import ast
import asyncio
import datetime
import difflib
import json
import os
import shutil
import sys
import wave
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "server" / "src"))

from myna.testbed.corpus import load_manifest, stamp_corpus, verify_corpus  # noqa: E402
from myna.testbed.metrics import _clean, keyword_score, normalize  # noqa: E402

SETTINGS = Path.home() / "snap/myna/common/.config/glib-2.0/settings"
PROVIDERS = Path("/var/snap")
VERDICTS = ("pass", "fail", "xfail", "xpass", "error")


def blob_dir() -> Path:
    return Path(os.environ.get("MYNA_CHARLIE_EVALS") or Path.home() / "myna-charlie-evals")


def parse_vocabulary(keyfile: str) -> list[str]:
    """The `vocabulary` string array of a GSettings keyfile, as written."""
    for line in keyfile.splitlines():
        key, _, value = line.partition("=")
        if key.strip() == "vocabulary":
            value = value.strip().removeprefix("@as").strip()
            return list(ast.literal_eval(value))
    return []


def _history_entry(settings: Path, time: str) -> dict | None:
    history = settings / "history.jsonl"
    if not history.is_file():
        return None
    for line in history.read_text(encoding="utf-8").splitlines():
        if line.strip() and str((entry := json.loads(line)).get("time")) == time:
            return entry
    return None


def _manifest(blob: Path) -> dict:
    path = blob / "manifest.json"
    if path.is_file():
        return json.loads(path.read_text(encoding="utf-8"))
    return {
        "schema_version": 1,
        "name": "charlie-evals",
        "expected_failures": {},
        "clips": [],
    }


def _write(blob: Path, manifest: dict) -> None:
    (blob / "manifest.json").write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )


def add(
    blob: Path,
    source: str,
    expected: str,
    *,
    settings: Path = SETTINGS,
    language: str | None = None,
    vocabulary: list[str] | None = None,
    note: str | None = None,
    case_id: str | None = None,
    expect_fail: dict[str, str] | None = None,
) -> dict:
    """Record a case: SOURCE is a WAV path or a past dictation's history time."""
    wav = Path(source).expanduser()
    if wav.is_file():
        entry = None
        when = datetime.date.today()
        origin = f"wav:{wav.name}"
    else:
        time = source.removesuffix(".wav")
        entry = _history_entry(settings, time)
        if entry is None or not entry.get("audio"):
            raise SystemExit(f"no past dictation {time} with audio in {settings}/history.jsonl")
        wav = settings / "history-audio" / entry["audio"]
        when = datetime.datetime.fromtimestamp(int(time)).date()
        origin = f"history:{time} {entry.get('model', '?')}"
    if vocabulary is None:
        keyfile = settings / "keyfile"
        vocabulary = parse_vocabulary(keyfile.read_text()) if keyfile.is_file() else []
    case_id = case_id or f"{when.isoformat()}-{wav.stem}"

    manifest = _manifest(blob)
    if any(c["id"] == case_id for c in manifest["clips"]):
        raise SystemExit(f"case {case_id} exists; pick another --id")
    with wave.open(str(wav)) as w:
        if w.getsampwidth() != 2:
            raise SystemExit(f"{wav}: {8 * w.getsampwidth()}-bit audio; 16-bit PCM only")
        rate, channels, frames = w.getframerate(), w.getnchannels(), w.getnframes()
    audio = blob / "audio" / f"{case_id}.wav"
    # Recordings of a person: readable by them alone.
    blob.mkdir(mode=0o700, parents=True, exist_ok=True)
    audio.parent.mkdir(mode=0o700, exist_ok=True)
    shutil.copyfile(wav, audio)
    case = {
        "id": case_id,
        "path": f"audio/{case_id}.wav",
        "text": expected,
        "language": language or (entry or {}).get("language") or "en",
        "category": "charlie",
        "duration_seconds": round(frames / rate, 3),
        "sample_rate_hz": rate,
        "channels": channels,
        "source": origin,
        "license": "LicenseRef-private-recording",
        "sha256": "",
        "keywords": list(vocabulary),
        "note": note,
        "recorded": when.isoformat(),
    }
    manifest["clips"].append(case)
    if expect_fail:
        manifest.setdefault("expected_failures", {})[case_id] = dict(expect_fail)
    _write(blob, manifest)
    try:
        stamp_corpus(blob / "manifest.json")
    except ValueError:
        audio.unlink()
        raise
    return case


def marks(blob: Path) -> dict[str, dict[str, str]]:
    return _manifest(blob).get("expected_failures", {})


def mark(blob: Path, case_id: str, backend: str, reason: str) -> None:
    manifest = _manifest(blob)
    if not any(c["id"] == case_id for c in manifest["clips"]):
        raise SystemExit(f"no case {case_id} in {blob}")
    manifest.setdefault("expected_failures", {}).setdefault(case_id, {})[backend] = reason
    _write(blob, manifest)


def unmark(blob: Path, case_id: str, backend: str) -> None:
    manifest = _manifest(blob)
    failures = manifest.get("expected_failures", {})
    failures.get(case_id, {}).pop(backend, None)
    if not failures.get(case_id):
        failures.pop(case_id, None)
    _write(blob, manifest)


def judge(expected: str, heard: str, keywords) -> str | None:
    """None when HEARD says EXPECTED (punctuation and case aside, vocabulary
    exactly as written), else what differs."""
    misses = []
    want, got = normalize(expected).split(), normalize(heard).split()
    if want != got:
        shown_want = _clean(expected, fold_case=False).split()
        shown_got = _clean(heard, fold_case=False).split()
        for op, a1, a2, b1, b2 in difflib.SequenceMatcher(a=want, b=got).get_opcodes():
            if op != "equal":
                misses.append(
                    " ".join(
                        [f"-{w}" for w in shown_want[a1:a2]] + [f"+{w}" for w in shown_got[b1:b2]]
                    )
                )
    score = keyword_score(expected, heard, keywords)
    if not misses and score.recalled_cased < score.in_reference:
        cased = _clean(heard, fold_case=False).split()
        wrong = [
            k for k in keywords if normalize(k) in normalize(expected).split() and k not in cased
        ]
        misses.append("vocabulary not as written: " + ", ".join(wrong or keywords))
    return "; ".join(misses) or None


@dataclass(frozen=True)
class Outcome:
    text: str | None = None
    error: str | None = None
    skipped: str | None = None


def report(cases: list[dict], failing: dict, results: dict) -> int:
    """Print each verdict and the totals per backend; 1 if the run fails."""
    backends = sorted({b for _, b in results})
    wid = max((len(c["id"]) for c in cases), default=0)
    wb = max((len(b) for b in backends), default=0)
    totals = {b: dict.fromkeys(VERDICTS, 0) for b in backends}
    for case in cases:
        for backend in backends:
            # A case the backend never got is a hole in the run, not a pass.
            outcome = results.get((case["id"], backend), Outcome(error="not run"))
            reason = failing.get(case["id"], {}).get(backend)
            if outcome.skipped:
                print(f"SKIP   {case['id']:<{wid}}  {backend:<{wb}}  ({outcome.skipped})")
                continue
            if outcome.error:
                verdict, detail = ("xfail" if reason else "error"), outcome.error
            else:
                detail = judge(case["text"], outcome.text or "", case.get("keywords", ()))
                if detail is None:
                    verdict = "xpass" if reason else "pass"
                else:
                    verdict = "xfail" if reason else "fail"
            totals[backend][verdict] += 1
            line = f"{verdict.upper():<6} {case['id']:<{wid}}  {backend:<{wb}}"
            print((line + (f"  ({reason})" if reason else "")).rstrip())
            if detail:
                print(f"         {detail}")
            if outcome.text is not None and verdict != "pass":
                print(f"         heard: {outcome.text}")
            if verdict == "xpass":
                print(
                    f"         known failure passes now: "
                    f"dev/charlie_evals.py unmark {case['id']} {backend}"
                )
    for backend, n in totals.items():
        print(f"{backend}: " + ", ".join(f"{n[v]} {v}" for v in VERDICTS))
    return int(any(n["fail"] or n["xpass"] or n["error"] for n in totals.values()))


def backends(root: Path = PROVIDERS) -> dict[str, Path]:
    """The speech providers installed under ROOT, by snap name: a
    provider.env naming a socket and no other role."""
    found = {}
    for env in sorted(root.glob("*/common/share/provider/provider.env")):
        fields = dict(line.split("=", 1) for line in env.read_text().splitlines() if "=" in line)
        if fields.get("UNIX_SOCKET") and fields.get("ROLE", "speech") == "speech":
            found[env.parents[3].name] = env.parent / fields["UNIX_SOCKET"]
    return found


def covers(served: tuple[str, ...], language: str) -> bool:
    """Whether a backend serving SERVED takes LANGUAGE (a tag's base counts)."""
    base = language.split("-")[0].lower()
    return any(s == "*" or s.split("-")[0].lower() == base for s in served)


async def _transcribe(socket: Path, case) -> Outcome:
    from myna.core import SessionConfig, WsUnixClient
    from myna.testbed import Harness
    from myna.testbed.adapter import Candidate

    source = case.open_source()
    client = WsUnixClient(socket)
    try:
        # As the daemon does: the vocabulary goes only where it is taken.
        caps = await client.capabilities()
        if not covers(caps.languages, case.language):
            return Outcome(skipped=f"serves {', '.join(caps.languages)}, not {case.language}")
        keywords = case.keywords if caps.keywords else ()
        record = await Harness().run(
            client=client,
            candidate=Candidate(model="?", engine="remote", streaming_strategy="?"),
            source=source,
            config=SessionConfig(
                audio_format=source.format, language=case.language, keywords=keywords
            ),
        )
    except Exception as exc:
        return Outcome(error=f"{type(exc).__name__}: {exc}")
    for timed in record.events:
        if timed.event.type == "transcription.error":
            ev = timed.event
            return Outcome(error=f"{getattr(ev, 'code', '?')}: {getattr(ev, 'message', '')}")
    return Outcome(text=record.transcript)


async def _served(socket: Path) -> str:
    """What the backend serves, for the record: its models, and whether it
    takes the vocabulary."""
    from myna.core import WsUnixClient

    try:
        caps = await WsUnixClient(socket).capabilities()
    except Exception as exc:
        return f"no answer ({type(exc).__name__}: {exc})"
    models = ", ".join(getattr(m, "id", str(m)) for m in caps.models) or "no model listed"
    return f"{models}; vocabulary {'taken' if caps.keywords else 'not taken'}"


def _corpus(blob: Path) -> tuple[list[dict], dict] | None:
    if not (blob / "manifest.json").is_file():
        print(f"charlie-evals: SKIPPED, no corpus at {blob} (set MYNA_CHARLIE_EVALS)")
        return None
    manifest = _manifest(blob)
    return manifest["clips"], manifest.get("expected_failures", {})


def _run(blob: Path, only_backends: list[str], only_cases: list[str]) -> int:
    if (corpus := _corpus(blob)) is None:
        return 0
    cases, failing = corpus
    verify_corpus(blob / "manifest.json")
    clips = [
        c for c in load_manifest(blob / "manifest.json") if c.id in only_cases or not only_cases
    ]
    found = backends()
    chosen = {b: s for b, s in found.items() if not only_backends or b in only_backends}
    if missing := set(only_backends) - set(found):
        raise SystemExit(f"not installed: {', '.join(sorted(missing))}")
    if not chosen:
        print(f"charlie-evals: SKIPPED, no speech backend installed under {PROVIDERS}")
        return 0
    print(f"charlie-evals: {len(clips)} case(s) from {blob}")
    results = {}
    for backend, socket in chosen.items():
        print(f"  {backend}: {asyncio.run(_served(socket))}")
        for clip in clips:
            results[clip.id, backend] = asyncio.run(_transcribe(socket, clip))
    return report([c for c in cases if c["id"] in {k.id for k in clips}], failing, results)


def _score(blob: Path, typed_path: Path) -> int:
    if (corpus := _corpus(blob)) is None:
        return 0
    cases, failing = corpus
    typed = json.loads(typed_path.read_text(encoding="utf-8"))
    results = {
        (case_id, backend): Outcome(text=text)
        if text is not None
        else Outcome(error="nothing typed")
        for case_id, per_backend in typed.items()
        for backend, text in per_backend.items()
    }
    return report(cases, failing, results)


def main(argv: list[str] | None = None, *, blob: Path | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("add", help="record a case from a past dictation or a WAV")
    p.add_argument("source", help="history time (or its .wav name), or a WAV path")
    p.add_argument("expected", help="the text it should give")
    p.add_argument("--language", help="default: the dictation's, else en")
    p.add_argument("--vocabulary", help="comma-separated; default: the keyfile's ('' for none)")
    p.add_argument("--note", help="what was weird")
    p.add_argument("--id", dest="case_id")
    p.add_argument("--expect-fail", action="append", default=[], metavar="BACKEND=REASON")
    p.add_argument("--settings", type=Path, default=SETTINGS)
    p = sub.add_parser("run", help="every case on every installed speech backend")
    p.add_argument("--backend", action="append", default=[])
    p.add_argument("--case", action="append", default=[])
    p = sub.add_parser("score", help="judge typed text: {case: {backend: text}}")
    p.add_argument("typed", type=Path)
    p = sub.add_parser("mark", help="a case is known to fail on a backend")
    p.add_argument("case_id")
    p.add_argument("backend")
    p.add_argument("reason")
    p = sub.add_parser("unmark", help="it passes now")
    p.add_argument("case_id")
    p.add_argument("backend")
    args = parser.parse_args(argv)
    blob = blob or blob_dir()

    if args.command == "add":
        vocabulary = None
        if args.vocabulary is not None:
            vocabulary = [w.strip() for w in args.vocabulary.split(",") if w.strip()]
        expect_fail = dict(item.partition("=")[::2] for item in args.expect_fail)
        case = add(
            blob,
            args.source,
            args.expected,
            settings=args.settings,
            language=args.language,
            vocabulary=vocabulary,
            note=args.note,
            case_id=args.case_id,
            expect_fail=expect_fail,
        )
        print(f"added {case['id']} ({case['language']}, vocabulary {case['keywords']}) to {blob}")
        return 0
    if args.command == "run":
        return _run(blob, args.backend, args.case)
    if args.command == "score":
        return _score(blob, args.typed)
    if args.command == "mark":
        mark(blob, args.case_id, args.backend, args.reason)
    else:
        unmark(blob, args.case_id, args.backend)
    return 0


if __name__ == "__main__":
    sys.exit(main())
