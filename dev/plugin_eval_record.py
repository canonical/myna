#!/usr/bin/env python3
"""Record your voice reading an eval set, one WAV per case. No GUI.

    dev/plugin_eval_record.py text-snap/evals/punctuation/spoken-punctuation-en-GB.md
    dev/plugin_eval_record.py FILE --redo 12        # record case 12 again
    dev/plugin_eval_record.py FILE --list           # which cases have audio

Shows the instructions once, then each prompt that has no recording yet:
Enter starts the microphone, Enter stops it, then Enter keeps the take,
`r` records it again, `p` plays it back, `s` skips, `q` quits (a re-run
resumes where you stopped). Audio is 16 kHz mono 16-bit, in
$MYNA_EVAL_AUDIO (default ~/.cache/myna/evals)/<set>/<voice>/NN.wav, outside
git; <voice> defaults to the `--voice` name `charles`. Needs `pw-record`
(or `arecord`), and `pw-play` or `aplay` to play back.
"""

from __future__ import annotations

import argparse
import os
import shutil
import signal
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import plugin_eval

READING_RULES = """\
How to read (full text in the eval file):
  - Natural pace. Say each punctuation word as written ("full stop", "new line").
  - Give each command its own beat: a breath before and after it.
    Lines marked [read straight through] have no beat; the words stay words.
  - Say numbers as words, never digits.
"""


def audio_dir(eval_file: Path, voice: str) -> Path:
    root = Path(os.environ.get("MYNA_EVAL_AUDIO", "~/.cache/myna/evals")).expanduser()
    return root / eval_file.stem / voice


def recorder(path: Path) -> list[str]:
    if shutil.which("pw-record"):
        return ["pw-record", "--rate", "16000", "--channels", "1", "--format", "s16", str(path)]
    if shutil.which("arecord"):
        return ["arecord", "-q", "-r", "16000", "-c", "1", "-f", "S16_LE", "-t", "wav", str(path)]
    raise SystemExit("no pw-record or arecord on this machine")


def player(path: Path) -> list[str]:
    for tool in ("pw-play", "aplay"):
        if shutil.which(tool):
            return [tool, str(path)]
    raise SystemExit("no pw-play or aplay on this machine")


def take(path: Path) -> bool:
    tmp = path.with_suffix(".part.wav")
    input("  Enter to start recording... ")
    proc = subprocess.Popen(recorder(tmp), stderr=subprocess.DEVNULL)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    try:
        input("  Recording. Enter to stop... ")
    finally:
        proc.send_signal(signal.SIGINT)
        proc.wait()
    if not tmp.exists() or tmp.stat().st_size == 0:
        print("  Nothing was recorded; check the microphone.")
        return False
    tmp.replace(path)
    return True


def show(case: plugin_eval.Case, n: int, total: int) -> None:
    straight = "  [read straight through]" if set(case.tags) & set(plugin_eval.UNBEATEN) else ""
    print(f"\n[{n}/{total}] case {case.id}{straight}\n\n    {case.prompt}\n")


def session(cases: list[plugin_eval.Case], out: Path, redo: bool) -> None:
    out.mkdir(parents=True, exist_ok=True)
    print(READING_RULES)
    for n, case in enumerate(cases, 1):
        path = out / f"{case.id}.wav"
        if path.exists() and not redo:
            continue
        while True:
            show(case, n, len(cases))
            if not take(path):
                continue
            while True:
                answer = input("  Enter keep, r redo, p play, s skip, q quit: ").strip().lower()
                if answer == "p":
                    subprocess.run(player(path), check=False)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
                    continue
                break
            if answer == "r":
                continue
            if answer == "s":
                path.unlink(missing_ok=True)
            if answer == "q":
                return
            break
    print(f"\nDone. Audio is in {out}")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("eval_file", type=Path)
    ap.add_argument("--voice", default="charles", help="speaker label, the audio subdirectory")
    ap.add_argument("--redo", metavar="ID", help="record this case again")
    ap.add_argument("--list", action="store_true", help="show which cases have audio")
    args = ap.parse_args()
    _, cases = plugin_eval.parse(args.eval_file.read_text())
    out = audio_dir(args.eval_file, args.voice)
    if args.list:
        have = [c.id for c in cases if (out / f"{c.id}.wav").exists()]
        print(
            f"{out}\n{len(have)}/{len(cases)} recorded; missing: "
            f"{' '.join(c.id for c in cases if c.id not in have) or 'none'}"
        )
        return
    if args.redo:
        cases = [c for c in cases if c.id == args.redo]
        if not cases:
            raise SystemExit(f"no case {args.redo}")
    try:
        session(cases, out, redo=bool(args.redo))
    except (KeyboardInterrupt, EOFError):
        print("\nStopped; run again to resume.")


if __name__ == "__main__":
    main()
