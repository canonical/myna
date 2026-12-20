#!/usr/bin/env python3
"""Write the myna-translation model components from pairs.tsv.

    dev/gen-translation-models.py [--check]

Each `pair` row of client/myna-text/data/translation/pairs.tsv becomes
translation-snap/models/model-translate-<pair>/ with its NOTICE, config.yml
and myna-text-model.json. Those directories are untracked; run this before
anything that reads them (translation-snap/dev/prepare.sh,
translation-snap/dev/download-models.sh, make lint-snaps). --check writes
nothing and fails when a file differs.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PAIRS = ROOT / "client/myna-text/data/translation/pairs.tsv"
MODELS = ROOT / "translation-snap/models"
CDN = "https://firefox-settings-attachments.cdn.mozilla.net/main-workspace/translations-models/"
LICENCE = "MPL-2.0"

CONFIG = """\
# Paths are relative to this file. Beam 1: both Firefox students lose chrF at
# beam 4 (tiny collapses), and beam 1 is the fastest.
models: [{model}]
vocabs: [{source}, {target}]
shortlist: [{shortlist}, false]
beam-size: 1
normalize: 1.0
word-penalty: 0
max-length-break: 128
mini-batch-words: 1024
workspace: 128
max-length-factor: 2.0
skip-cost: true
cpu-threads: 1
quiet: true
quiet-translation: true
gemm-precision: int8shiftAlphaAll
"""

NOTICE = """\
{name}: the Firefox Translations {pair_name} student
model {tier}(version {version}), Copyright Mozilla and contributors,
licensed under the Mozilla Public License 2.0 (LICENSE in this component).

Source: Mozilla's Firefox Translations models,
https://github.com/mozilla/firefox-translations-models (the files themselves
are served from the Remote Settings collection "translations-models" of
https://firefox.settings.services.mozilla.com). The model files are shipped
unmodified; their sha256 are:

{hashes}

config.yml and myna-text-model.json are Canonical's own (AGPL-3.0-or-later).
The runtime that executes the model, bergamot-translator (MPL-2.0), and its
bundled libraries are noted in the myna-translation snap's NOTICE.
"""


def tag(code: str) -> str:
    """A BCP 47 tag as the manifests spell it: the script subtag is title case."""
    return "-".join(p.title() if len(p) == 4 else p for p in code.split("-"))


def read_table(path: Path) -> tuple[dict[str, str], list[list[str]]]:
    langs: dict[str, str] = {}
    pairs: list[list[str]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        kind, *cells = line.split("\t")
        if kind == "lang":
            langs[cells[0]] = cells[1]
        elif kind == "pair":
            pairs.append(cells)
        else:
            sys.exit(f"{path}: unknown row kind {kind!r}")
    return langs, pairs


def render(langs: dict[str, str], row: list[str]) -> dict[str, str]:
    pair, code, flavor, version, latency, quality, size, *cells = row
    source, target = pair.rsplit("-", 1) if pair.count("-") == 1 else _split(pair, langs)
    pair_name = f"{langs[source]} to {langs[target]}"
    name = f"model-translate-{pair}"
    tier = "" if flavor == "mozilla" else f'"{flavor}" '
    files = [(cells[i], cells[i + 1]) for i in range(0, len(cells), 2)]
    names = [f"model.{code}.intgemm.alphas.bin", f"lex.50.50.{code}.s2t.bin"]
    names += (
        [f"vocab.{code}.spm"] if len(files) == 3 else [f"srcvocab.{code}.spm", f"trgvocab.{code}.spm"]
    )
    width = max(len(n) for n in names)
    hashes = "\n".join(f"  {n:<{width}}  {sha}" for n, (sha, _) in zip(names, files, strict=True))
    release = f"version {version}" if flavor == "mozilla" else f"{flavor} {version}"
    label = "" if flavor == "mozilla" else f" {flavor}"
    manifest = {
        "kind": "bergamot",
        "id": f"bergamot-{flavor}-{pair}",
        "label": pair_name if flavor == "mozilla" else f"{pair_name} ({flavor})",
        "task": "text.translate",
        "class": "translate",
        "covers": {"language": [tag(source)], "to": [tag(target)]},
        "latency_ms": int(latency),
        "quality": float(quality),
        "config": "config.yml",
        "license": LICENCE,
        "attribution": f"Mozilla and contributors, Firefox Translations ({release})",
        "source": "https://github.com/mozilla/firefox-translations-models",
        "summary": f"{pair_name} translation (Firefox Translations{label})",
        "description": (
            f"Mozilla's Firefox Translations {pair_name} student model\n"
            f"({LICENCE}), run by bergamot-translator. About {size} MB."
        ),
        "files": [
            {"name": n, "sha256": sha, "url": CDN + path}
            for n, (sha, path) in zip(names, files, strict=True)
        ],
    }
    vocabs = [n for n in names if "vocab" in n]
    config = CONFIG.format(
        model=names[0], source=vocabs[0], target=vocabs[-1], shortlist=names[1]
    )
    notice = NOTICE.format(
        name=name, pair_name=pair_name, tier=tier, version=version, hashes=hashes
    )
    return {
        "NOTICE": notice,
        "config.yml": config,
        "myna-text-model.json": json.dumps(manifest, indent=2, ensure_ascii=False) + "\n",
    }


def _split(pair: str, langs: dict[str, str]) -> tuple[str, str]:
    for i, ch in enumerate(pair):
        if ch == "-" and pair[:i] in langs and pair[i + 1 :] in langs:
            return pair[:i], pair[i + 1 :]
    sys.exit(f"cannot split pair {pair!r} into two known languages")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    langs, rows = read_table(PAIRS)
    stale = []
    for row in rows:
        directory = MODELS / f"model-translate-{row[0]}"
        for filename, text in render(langs, row).items():
            path = directory / filename
            if path.is_file() and path.read_text(encoding="utf-8") == text:
                continue
            stale.append(path)
            if not args.check:
                directory.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
    if args.check and stale:
        print(f"{len(stale)} generated files are stale: run {Path(__file__).name}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
