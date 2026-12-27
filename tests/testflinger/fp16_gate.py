#!/usr/bin/env python3
"""Parakeet v3's NVIDIA engine over FLEURS in all 25 of its languages, clean
and with 5 dB babble, batch and streaming, plus the bench's LibriSpeech clips:
per-language WER for one model dir, and a comparison of two runs against the
bar (no language's WER rises more than 0.2 points).

    fp16_gate.py run --model DIR --out run.json [--clips 50]
    fp16_gate.py compare BASE.json CANDIDATE.json

The clips are a seeded sample of each locale's test split. Babble is six other
clips of the same locale summed and scaled to 5 dB below the speech, so both
models hear the same audio. Streaming is fed at 8x real time.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import random
import re
import sys
import tarfile
import unicodedata
import wave
from array import array
from pathlib import Path

import numpy as np

from myna.core import AudioFormat, PcmChunk, SessionConfig
from myna.core.events import TranscriptionDone
from myna.testbed import parakeet
from myna.testbed.parakeet import ParakeetAdapter

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)
FLEURS = Path.home() / ".cache/myna/corpus-src/fleurs"
LOCALES = [
    "bg_bg",
    "cs_cz",
    "da_dk",
    "de_de",
    "el_gr",
    "en_us",
    "es_419",
    "et_ee",
    "fi_fi",
    "fr_fr",
    "hr_hr",
    "hu_hu",
    "it_it",
    "lt_lt",
    "lv_lv",
    "mt_mt",
    "nl_nl",
    "pl_pl",
    "pt_br",
    "ro_ro",
    "ru_ru",
    "sk_sk",
    "sl_si",
    "sv_se",
    "uk_ua",
]
BAR_POINTS = 0.2
BABBLE_DB = 5.0
BABBLE_VOICES = 6
STREAM_SPEEDUP = 8
BOOTSTRAPS = 10_000
ALPHA = 0.05


def normalise(text: str) -> list[str]:
    text = unicodedata.normalize("NFKC", text).casefold().replace("-", " ")
    kept = "".join(c if (c.isalnum() or c in "' ") else " " for c in text)
    return kept.split()


def edits(ref: list[str], hyp: list[str]) -> int:
    row = list(range(len(hyp) + 1))
    for i, r in enumerate(ref, 1):
        prev, row[0] = row[0], i
        for j, h in enumerate(hyp, 1):
            prev, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, prev + (r != h))
    return row[-1]


def float_wav(raw: bytes) -> np.ndarray:
    """The samples of a 16 kHz mono WAV, 16-bit or float32 (FLEURS ships float), as int16 scale."""
    at = raw.index(b"data")
    size = int.from_bytes(raw[at + 4 : at + 8], "little")
    body = raw[at + 8 : at + 8 + size]
    if int.from_bytes(raw[20:22], "little") == 3:
        return np.frombuffer(body[: len(body) // 4 * 4], dtype=np.float32) * 32768.0
    return np.frombuffer(body[: len(body) // 2 * 2], dtype=np.int16).astype(np.float32)


def fleurs_clips(locale: str, count: int) -> list[tuple[str, str, np.ndarray]]:
    root = FLEURS / locale
    refs: dict[str, str] = {}
    for line in (root / "test.tsv").read_text().splitlines():
        cols = line.split("\t")
        refs[cols[1]] = cols[2]
    with tarfile.open(root / "test.tar.gz") as tar:
        names = sorted({Path(m.name).name for m in tar if m.isfile()} & set(refs))
    random.Random(0).shuffle(names)  # noqa: S311 - a seeded sample, not a secret
    wanted = set(names[: count + BABBLE_VOICES])
    audio: dict[str, np.ndarray] = {}
    with tarfile.open(root / "test.tar.gz") as tar:
        for member in tar:
            name = Path(member.name).name
            if name in wanted and member.isfile():
                data = tar.extractfile(member)
                if data is None:
                    continue
                audio[name] = float_wav(data.read())
    ordered = [n for n in names if n in audio]
    return [(n, refs[n], audio[n]) for n in ordered]


def babbled(speech: np.ndarray, voices: list[np.ndarray], seed: int) -> np.ndarray:
    rng = random.Random(seed)  # noqa: S311 - seeded babble
    mix = np.zeros_like(speech)
    for voice in rng.sample(voices, min(BABBLE_VOICES, len(voices))):
        start = rng.randrange(max(1, len(voice)))
        shifted = np.roll(voice, -start)
        reps = -(-len(speech) // len(shifted))
        mix += np.tile(shifted, reps)[: len(speech)]
    speech_rms = float(np.sqrt(np.mean(speech**2))) or 1.0
    noise_rms = float(np.sqrt(np.mean(mix**2))) or 1.0
    mix *= speech_rms / noise_rms / (10 ** (BABBLE_DB / 20))
    return np.clip(speech + mix, -32768, 32767)


def pcm_bytes(samples: np.ndarray) -> bytes:
    return array("h", samples.astype(np.int16).tolist()).tobytes()


async def decode(adapter: ParakeetAdapter, pcm: bytes, realtime: bool, language: str) -> str:
    text: list[str] = []

    async def emit(event: object) -> None:
        if isinstance(event, TranscriptionDone):
            text.append(event.text)

    async def audio():
        step = 3200 if realtime else 64000
        for i in range(0, len(pcm), step):
            yield PcmChunk(data=pcm[i : i + step], format=FORMAT)
            if realtime:
                await asyncio.sleep(step / 32000 / STREAM_SPEEDUP)

    await adapter.run_session(SessionConfig(audio_format=FORMAT, language=language), audio(), emit)
    return text[-1] if text else ""


def librispeech() -> list[tuple[str, str, np.ndarray]]:
    manifest = Path.home() / "Projects/myna/corpus/english/manifest.json"
    out = []
    for c in json.loads(manifest.read_text())["clips"]:
        with wave.open(str(manifest.parent / c["path"])) as w:
            pcm = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32)
        out.append((c["id"], c["text"], pcm))
    return out


async def run(args: argparse.Namespace) -> None:
    sets: dict[str, tuple[str, list[tuple[str, str, np.ndarray]], list[np.ndarray]]] = {}
    for locale in LOCALES:
        clips = fleurs_clips(locale, args.clips)
        test, voices = clips[: args.clips], [c[2] for c in clips[args.clips :]]
        voices = voices or [c[2] for c in test]
        sets[locale] = (locale.split("_")[0], test, voices)
    ls = librispeech()
    sets["librispeech"] = ("en", ls, [c[2] for c in ls])
    result: dict[str, dict[str, dict[str, dict[str, int]]]] = {}
    texts: dict[str, dict[str, str]] = {}
    if args.bucket:
        parakeet.CUDA_BUCKET_FRAMES = args.bucket
    only = set(args.only.split(",")) if args.only else set()
    refs: dict[str, str] = {}
    for _lang, clips, _voices in sets.values():
        refs.update({cid: ref for cid, ref, _ in clips})
    if args.resume and args.out.exists():
        saved = json.loads(args.out.read_text())
        result, texts = saved["results"], saved["texts"]

    def save() -> None:
        tmp = args.out.with_suffix(".tmp")
        tmp.write_text(json.dumps({"results": result, "texts": texts, "refs": refs}))
        tmp.replace(args.out)

    for mode in args.modes.split(","):
        adapter = ParakeetAdapter(args.model, device="cuda", streaming=mode == "streaming")
        first = next(iter(sets.values()))[1][0][2]
        await decode(adapter, pcm_bytes(first), False, "en")
        for name, (lang, clips, voices) in sets.items():
            for cond in ("clean", "babble"):
                if only and f"{name}:{cond}" not in only:
                    continue
                if mode in result.get(name, {}).get(cond, {}):
                    continue
                err = words = 0
                for k, (cid, ref, samples) in enumerate(clips):
                    heard = samples if cond == "clean" else babbled(samples, voices, k)
                    hyp = await decode(adapter, pcm_bytes(heard), mode == "streaming", lang)
                    r = normalise(ref)
                    err += edits(r, normalise(hyp))
                    words += len(r)
                    texts.setdefault(f"{name}/{cond}/{mode}", {})[cid] = hyp
                result.setdefault(name, {}).setdefault(cond, {})[mode] = {
                    "errors": err,
                    "words": words,
                }
                sys.stdout.write(
                    f"{mode:9} {name:12} {cond:6} WER {100 * err / max(words, 1):5.2f}% "
                    f"({err}/{words})\n"
                )
                sys.stdout.flush()
                save()
    save()


def results_of(path: Path) -> dict[str, dict[str, dict[str, dict[str, int]]]]:
    """The results of a run: its JSON, or the WER lines of its log (logs from
    several runs may be concatenated, a later line replacing an earlier one)."""
    if path.suffix == ".json":
        return json.loads(path.read_text())["results"]
    line = re.compile(r"(\w+)\s+(\S+)\s+(clean|babble)\s+WER\s+[\d.]+% \((\d+)/(\d+)\)")
    out: dict[str, dict[str, dict[str, dict[str, int]]]] = {}
    for text in path.read_text().splitlines():
        if m := line.match(text):
            mode, name, cond, errors, words = m.groups()
            out.setdefault(name, {}).setdefault(cond, {})[mode] = {
                "errors": int(errors),
                "words": int(words),
            }
    return out


def compare(args: argparse.Namespace) -> int:
    base = results_of(args.base)
    cand = results_of(args.candidate)
    worst = 0.0
    failed: list[str] = []
    sys.stdout.write(f"{'set':12} {'cond':6} {'mode':9} {'base':>7} {'cand':>7} {'delta':>7}\n")
    for name in base:
        for cond in base[name]:
            for mode in base[name][cond]:
                if mode not in cand.get(name, {}).get(cond, {}):
                    continue
                b, c = base[name][cond][mode], cand[name][cond][mode]
                bw, cw = 100 * b["errors"] / b["words"], 100 * c["errors"] / c["words"]
                worst = max(worst, cw - bw)
                if cw - bw > BAR_POINTS:
                    failed.append(f"{name}/{cond}/{mode} +{cw - bw:.2f}")
                sys.stdout.write(
                    f"{name:12} {cond:6} {mode:9} {bw:7.2f} {cw:7.2f} {cw - bw:+7.2f}\n"
                )
    verdict = "FAIL " + ", ".join(failed) if failed else "PASS"
    sys.stdout.write(f"worst rise {worst:+.2f} pt, bar {BAR_POINTS}: {verdict}\n")
    return 1 if failed else 0


def corpus_refs() -> dict[str, str]:
    """Every reference there is: for runs saved before they carried their own."""
    refs: dict[str, str] = {}
    for locale in LOCALES:
        for line in (FLEURS / locale / "test.tsv").read_text().splitlines():
            cols = line.split("\t")
            refs[cols[1]] = cols[2]
    manifest = Path.home() / "Projects/myna/corpus/english/manifest.json"
    refs.update({c["id"]: c["text"] for c in json.loads(manifest.read_text())["clips"]})
    return refs


def per_clip_errors(run_json: dict, key: str) -> dict[str, tuple[int, int]]:
    """Errors and reference words per clip of one set (``locale/cond/mode``)."""
    out = {}
    refs = run_json.get("refs") or corpus_refs()
    for cid, hyp in run_json["texts"][key].items():
        ref = normalise(refs[cid])
        out[cid] = (edits(ref, normalise(hyp)), len(ref))
    return out


def bootstrap(args: argparse.Namespace) -> int:
    """Paired bootstrap per set, over clips, of candidate minus base WER: a set
    is worse when the one-sided p, Holm-corrected across all sets, is below
    ALPHA (its CI at that level lies entirely above 0)."""
    base = json.loads(args.base.read_text())
    cand = json.loads(args.candidate.read_text())
    rng = np.random.default_rng(0)
    rows = []
    for key in sorted(set(base["texts"]) & set(cand["texts"])):
        b, c = per_clip_errors(base, key), per_clip_errors(cand, key)
        ids = sorted(set(b) & set(c))
        delta = np.array([c[i][0] - b[i][0] for i in ids], dtype=float)
        words = np.array([b[i][1] for i in ids], dtype=float)
        pick = rng.integers(0, len(ids), size=(BOOTSTRAPS, len(ids)))
        boot = delta[pick].sum(axis=1) / words[pick].sum(axis=1) * 100
        p = (1 + int((boot <= 0).sum())) / (BOOTSTRAPS + 1)
        lo, hi = np.percentile(boot, [2.5, 97.5])
        rows.append(
            (
                key,
                len(ids),
                100 * sum(b[i][0] for i in ids) / words.sum(),
                100 * sum(c[i][0] for i in ids) / words.sum(),
                float(lo),
                float(hi),
                p,
            )
        )
    order = sorted(range(len(rows)), key=lambda i: rows[i][6])
    holm = [1.0] * len(rows)
    running = 0.0
    for rank, i in enumerate(order):
        running = max(running, min(1.0, rows[i][6] * (len(rows) - rank)))
        holm[i] = running
    sys.stdout.write(
        f"{'set':26} {'n':>3} {'base':>6} {'cand':>6} {'ci95 of delta':>16} {'p':>7} {'holm':>6}\n"
    )
    worse = 0
    for i, (key, n, bw, cw, lo, hi, p) in enumerate(rows):
        flag = "WORSE" if holm[i] < ALPHA else ""
        worse += bool(flag)
        sys.stdout.write(
            f"{key:26} {n:3d} {bw:6.2f} {cw:6.2f} {lo:+7.2f}..{hi:+6.2f} "
            f"{p:7.4f} {holm[i]:6.3f} {flag}\n"
        )
    keys = [r[0] for r in rows]
    errors = sum(e for k in keys for e, _ in per_clip_errors(cand, k).values())
    base_errors = sum(e for k in keys for e, _ in per_clip_errors(base, k).values())
    sys.stdout.write(
        f"{len(rows)} sets, {worse} significantly worse (Holm, alpha {ALPHA}); "
        f"errors {base_errors} -> {errors}\n"
    )
    return 1 if worse else 0


def merge(args: argparse.Namespace) -> int:
    """One run out of several: a set in a later input replaces the same set in an
    earlier one (the 50-clip streaming rerun over the 20-clip pass)."""
    merged: dict = {"texts": {}, "refs": {}}
    for path in args.inputs:
        run_json = json.loads(path.read_text())
        merged["texts"].update(run_json["texts"])
        merged["refs"].update(run_json.get("refs") or corpus_refs())
    args.out.write_text(json.dumps(merged))
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("--model", required=True)
    r.add_argument("--out", type=Path, required=True)
    r.add_argument("--clips", type=int, default=50)
    r.add_argument("--modes", default="batch,streaming")
    r.add_argument(
        "--resume", action="store_true", help="keep the sets --out already holds and run the rest"
    )
    r.add_argument("--only", help="comma separated LOCALE:COND sets (nl_nl:babble), default all")
    r.add_argument(
        "--bucket",
        type=int,
        help="CUDA_BUCKET_FRAMES: a differently padded fp32 run is the noise floor",
    )
    m = sub.add_parser("merge")
    m.add_argument("out", type=Path)
    m.add_argument("inputs", type=Path, nargs="+")
    b = sub.add_parser("bootstrap")
    b.add_argument("base", type=Path)
    b.add_argument("candidate", type=Path)
    c = sub.add_parser("compare")
    c.add_argument("base", type=Path)
    c.add_argument("candidate", type=Path)
    args = ap.parse_args()
    if args.cmd == "run":
        asyncio.run(run(args))
        return 0
    if args.cmd == "merge":
        return merge(args)
    if args.cmd == "bootstrap":
        return bootstrap(args)
    return compare(args)


if __name__ == "__main__":
    sys.exit(main())
