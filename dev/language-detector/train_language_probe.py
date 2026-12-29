#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["numpy", "scikit-learn"]
# ///
"""Train the language probe: a linear read of Parakeet's own encoder frames
that says "this session is probably in a language Parakeet follows", so the
language guard can leave Whisper out of it.

    dev/language-detector/train_language_probe.py OUT.json --dev DIR [DIR ...] --test DIR [DIR ...]

Each cache directory holds, per FLEURS locale, ``<locale>.npz`` (88 encoder frames of 1024
per session, float16) and ``<locale>.json`` (one row per session: ``lang``,
``i`` the clip index, ``cond``, ``inside``, ``n`` frames, ``flag`` Whisper's
verdict). Sessions are clips in clean, babble, quiet and quiet-babble
conditions. The features are the mean and the standard deviation over time of
the frames. Training uses the --dev caches and the even clips of the --test caches; the odd
clips of the --test caches are the frozen split the numbers are reported on.

The threshold ``g`` is the lowest score of any session Whisper catches (flags
as a language Parakeet cannot follow), scored by a model that never saw that
language: one model per language outside Parakeet's, trained without it. A
session scoring below ``g`` has never been one Whisper would have caught.
``--margin`` lowers ``g`` by that fraction of the gap between ``g`` and the
median supported session, which sends more sessions to Whisper.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path

import numpy as np
from sklearn.linear_model import LogisticRegression
from sklearn.preprocessing import StandardScaler

VERSION = 1
C = 0.01


def stamp(payload: dict) -> str:
    """Names the encoder and the numbers: a retrained probe is told apart in the
    perf baseline."""
    numbers = [payload[k] for k in ("weights", "mean", "scale", "bias", "g")]
    digest = hashlib.sha256(json.dumps(numbers, separators=(",", ":")).encode()).hexdigest()
    return f"{payload['encoder']}+probe{payload['version']}-{digest[:12]}"


def load(directories: list[Path]) -> tuple[np.ndarray, list[dict]]:
    verdicts: dict[tuple, bool] = {}
    for directory in directories:
        for meta_path in directory.glob("*.json"):
            for row in json.loads(meta_path.read_text(encoding="utf-8")):
                if "flag" in row:
                    verdicts[row["lang"], row["i"], row["cond"]] = row["flag"] is not None
    features, rows = [], []
    for directory in directories:
        for meta_path in sorted(directory.glob("*.json")):
            meta = json.loads(meta_path.read_text(encoding="utf-8"))
            if not meta:
                continue
            frames = np.load(meta_path.with_suffix(".npz"))["frames"].astype(np.float32)
            for row, frame in zip(meta, frames, strict=True):
                n = max(1, row["n"])
                features.append(np.concatenate([frame[:n].mean(0), frame[:n].std(0)]))
                row["whisper"] = verdicts.get((row["lang"], row["i"], row["cond"]), False)
                rows.append(row)
    return np.array(features), rows


def fit(x: np.ndarray, y: np.ndarray) -> tuple[StandardScaler, LogisticRegression]:
    scaler = StandardScaler().fit(x)
    model = LogisticRegression(C=C, max_iter=2000, class_weight="balanced")
    return scaler, model.fit(scaler.transform(x), y)


def score(model: tuple[StandardScaler, LogisticRegression], x: np.ndarray) -> np.ndarray:
    return model[1].decision_function(model[0].transform(x))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("out", type=Path)
    parser.add_argument("--dev", type=Path, nargs="+", required=True)
    parser.add_argument("--test", type=Path, nargs="+", required=True)
    parser.add_argument("--margin", type=float, default=0.2)
    parser.add_argument("--encoder", default="parakeet-tdt-0.6b-v3-int8")
    args = parser.parse_args()

    dx, dr = load(args.dev)
    tx, tr = load(args.test)
    x = np.concatenate([dx, tx])
    rows = dr + tr
    frozen = np.array([i >= len(dr) and r["i"] % 2 == 1 for i, r in enumerate(rows)])
    unsupported = np.array([not r["inside"] for r in rows])
    lang = np.array([r["lang"] for r in rows])
    whisper = np.array([r["whisper"] for r in rows])
    train = ~frozen
    held_out_langs = sorted(set(lang[unsupported & frozen]) & set(lang[unsupported & train]))

    # g: scores from models that never saw the language of the session.
    caught: list[float] = []
    lolo: dict[str, tuple[StandardScaler, LogisticRegression]] = {}
    for held in held_out_langs:
        keep = train & (~unsupported | (lang != held))
        model = lolo[held] = fit(x[keep], unsupported[keep].astype(int))
        pick = train & (lang == held) & unsupported & whisper
        caught += list(score(model, x[pick]))
    g0 = float(min(caught))

    final = fit(x[train], unsupported[train].astype(int))
    supported_median = float(np.median(score(final, x[train & ~unsupported])))
    g = g0 - args.margin * (g0 - supported_median)
    print(
        f"{len(caught)} Whisper catches (held-out language): lowest {g0:.2f}; "
        f"median supported {supported_median:.2f}; shipped g {g:.2f} (margin {args.margin})"
    )

    bucket = np.array([float(r.get("target", 7.0)) for r in rows])
    print("by seconds of audio encoded: lowest score a held-out model gave a Whisper catch")
    for length in sorted(set(bucket)):
        low = []
        for h in held_out_langs:
            pick = train & (lang == h) & unsupported & whisper & (bucket == length)
            if pick.any():
                low.append(score(lolo[h], x[pick]).min())
        print(f"  {length:4.0f} s: " + (f"lowest {min(low):.2f}" if low else "no catches"))
    conditions = sorted({r["cond"] for r in rows})
    print(
        "frozen split (odd test clips): Whisper catches the gate loses, supported sessions "
        "that skip Whisper, by length and condition"
    )
    for label, models in (("final model", None), ("leave-one-language-out", lolo)):
        for length in sorted(set(bucket)):
            for cond in conditions:
                lost = total = skipped = supported = 0
                for held in held_out_langs:
                    model = final if models is None else models[held]
                    pick = np.flatnonzero(
                        frozen & (lang == held) & unsupported & whisper & (bucket == length)
                    )
                    pick = [i for i in pick if rows[i]["cond"] == cond]
                    if pick:
                        lost += int((score(model, x[pick]) < g).sum())
                        total += len(pick)
                    if models is not None or held == held_out_langs[0]:
                        pick = np.flatnonzero(frozen & ~unsupported & (bucket == length))
                        pick = [i for i in pick if rows[i]["cond"] == cond]
                        if pick:
                            skipped += int((score(model, x[pick]) < g).sum())
                            supported += len(pick)
                if supported:
                    print(
                        f"  {label:24s} {length:3.0f} s {cond:13s} lost {lost}/{total}   "
                        f"skip {100 * skipped / supported:.1f}% of {supported}"
                        + ("" if models is None else " (summed over models)")
                    )

    scaler, model = final
    payload = {
        "version": VERSION,
        "encoder": args.encoder,
        "frames": 88,
        "g": round(g, 4),
        "bias": round(float(model.intercept_[0]), 6),
        "mean": [round(float(v), 6) for v in scaler.mean_],
        "scale": [round(float(v), 6) for v in scaler.scale_],
        "weights": [round(float(v), 6) for v in model.coef_[0]],
    }
    payload["stamp"] = stamp(payload)
    args.out.write_text(json.dumps(payload, separators=(",", ":")) + "\n", encoding="utf-8")
    print("wrote", args.out, args.out.stat().st_size, "bytes")


if __name__ == "__main__":
    sys.exit(main())
