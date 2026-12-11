"""Fetch the openly licensed text the tagger's examples are made from,
and the base model it is fine-tuned from.

    python sources.py <data_dir>

Each file comes from a pinned revision, its licence is read from the card
at that revision and must be in LICENCES, and <data_dir>/SOURCES.json
records repo, revision, licence, file and sha256 for the NOTICE. A file
already there with the recorded hash is kept. The base model lands in
<data_dir>/base.
"""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

from huggingface_hub import HfApi, hf_hub_download

LICENCES = {"cc-by-4.0", "mit"}

SOURCES = [
    {
        "name": "soda",
        "repo": "allenai/soda",
        "revision": "fdc848ab0183208ea7808206c91c724414d0a071",
        "files": ["valid.parquet", "test.parquet"],
        "cite": "SODA, Kim et al. 2023",
    },
    {
        "name": "spc",
        "repo": "google/Synthetic-Persona-Chat",
        "revision": "a520ad7f999ca7e6dfdc25fed9f5070bf6f87b42",
        "files": [
            "data/Synthetic-Persona-Chat_train.csv",
            "data/Synthetic-Persona-Chat_valid.csv",
            "data/Synthetic-Persona-Chat_test.csv",
        ],
        "cite": "Synthetic-Persona-Chat, Jandaghi et al. 2023, Google",
    },
    {
        "name": "base",
        "repo": "microsoft/MiniLM-L12-H384-uncased",
        "type": "model",
        "revision": "44acabbec0ef496f6dbc93adadea57f376b7c0ec",
        "files": ["config.json", "pytorch_model.bin", "vocab.txt"],
        "cite": "MiniLM, Wang et al. 2020, Microsoft",
    },
]


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def licence(repo: str, revision: str, kind: str) -> str:
    api = HfApi()
    info = api.model_info if kind == "model" else api.dataset_info
    card = info(repo, revision=revision).card_data
    found = card.get("license") if card else None
    found = found[0] if isinstance(found, list) else found
    if found not in LICENCES:
        raise SystemExit(f"{repo}@{revision}: licence {found!r} is not in {sorted(LICENCES)}")
    return found


def main() -> None:
    data = Path(sys.argv[1])
    record = data / "SOURCES.json"
    known = (
        {(f["repo"], f["file"]): f["sha256"] for f in json.loads(record.read_text())}
        if record.exists()
        else {}
    )
    rows = []
    for src in SOURCES:
        kind = src.get("type", "dataset")
        lic = licence(src["repo"], src["revision"], kind)
        for name in src["files"]:
            local = data / src["name"] / name
            if not (local.exists() and known.get((src["repo"], name)) == sha256(local)):
                hf_hub_download(
                    src["repo"],
                    name,
                    repo_type=kind,
                    revision=src["revision"],
                    local_dir=data / src["name"],
                )
            rows.append(
                {
                    "source": src["name"],
                    "repo": src["repo"],
                    "revision": src["revision"],
                    "licence": lic,
                    "cite": src["cite"],
                    "file": name,
                    "sha256": sha256(local),
                }
            )
            print(lic, src["repo"], name, rows[-1]["sha256"])
    record.write_text(json.dumps(rows, indent=1) + "\n")


if __name__ == "__main__":
    main()
