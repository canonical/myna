"""Measure tagger candidates as the cleanup step runs them: the real
`myna-text` provider, stutter rule first, then the model at its tau.

    python evaluate.py --bin target/release/myna-text \\
        --system shipped=<model dir>:0.9 --system new=<model dir>:0.9 \\
        --repair self-repair-en.md --tidy tidy_en.jsonl... --clean clean_en.jsonl

A model dir holds tagger.onnx and tokenizer.json; each system is served
from its own provider with the repo's manifest at the given tau. Tau 1.0
leaves the stutter rule alone, so `--system rule=<any model dir>:1.0`
tells the rule's damage from the model's: the `excl. rule` columns do not
count words or cases the rule alone gets wrong. Scored with
dev/repair_eval.py (words deleted, precision first):

- repair: the self-repair set; precision, recall, repairs exact, literal
  cases damaged (the bar: precision >= 0.95, at most 1 of 72 damaged);
- tidy: fillers, repeats and repairs with literal negatives; exact, words
  deleted, negatives damaged;
- clean: plain sentences, which must come back as they went in;
- latency: per call through the socket, p50 and p95.
"""

from __future__ import annotations

import argparse
import importlib
import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
MANIFEST = REPO / "text-snap/models/model-disfluency-en/myna-text-model.json"
RULE = "rule"


def serve(binary: str, model: Path, tau: float, root: Path, template: Path):
    comp = root / "model-disfluency-en"
    comp.mkdir(parents=True)
    for name in ("tagger.onnx", "tokenizer.json"):
        (comp / name).symlink_to(model.resolve() / name)
    manifest = json.loads(template.read_text())
    manifest["tau"] = tau
    (comp / "myna-text-model.json").write_text(json.dumps(manifest))
    sock = root / "text.sock"
    proc = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [binary, "--socket", str(sock), "--models", str(root)], stdout=subprocess.DEVNULL
    )
    for _ in range(200):
        if sock.exists():
            return proc, sock
        time.sleep(0.05)
    proc.kill()
    raise SystemExit(f"{binary} did not come up")


def outputs(args, spec: str, setup: dict, cases, tidy, clean) -> dict:
    provider_class = importlib.import_module("plugin_eval").Provider
    model, _, tau = spec.rpartition(":")
    took: list[float] = []
    with tempfile.TemporaryDirectory() as tmp:
        proc, sock = serve(args.bin, Path(model), float(tau), Path(tmp), Path(args.manifest))
        provider = provider_class(str(sock), setup)

        def run(text: str) -> str:
            t0 = time.perf_counter()
            got = provider.run(text, {})
            took.append((time.perf_counter() - t0) * 1000)
            return got

        try:
            return {
                "repair": {c.id: run(c.prompt) for c in cases},
                "tidy": {r["id"]: run(r["input"]) for r in tidy},
                "clean": [run(t) for t in clean],
                "ms": took,
            }
        finally:
            proc.kill()
            proc.wait()


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--bin", required=True)
    ap.add_argument("--system", action="append", required=True, help="name=model_dir:tau")
    ap.add_argument("--repair", required=True)
    ap.add_argument("--tidy", action="append", default=[])
    ap.add_argument("--clean")
    ap.add_argument("--scorer-dir", default=str(REPO / "dev"), help="has repair_eval.py")
    ap.add_argument("--manifest", default=str(MANIFEST), help="served with each system")
    ap.add_argument("--json", help="write every output here")
    ap.add_argument("-v", "--verbose", action="store_true")
    args = ap.parse_args()
    sys.path.insert(0, args.scorer_dir)
    # Imported by name: repair_eval.py lives beside plugin_eval.py in dev/.
    parse = importlib.import_module("plugin_eval").parse
    scorer = importlib.import_module("repair_eval")
    deletions, total, words = scorer.deletions, scorer.total, scorer.words

    setup, cases = parse(Path(args.repair).read_text())
    tidy = [json.loads(ln) for path in args.tidy for ln in Path(path).read_text().splitlines()]
    clean = []
    if args.clean:
        clean = [json.loads(ln)["text"] for ln in Path(args.clean).read_text().splitlines()]

    def exact(got: str, want: str) -> bool:
        return words(got) == words(want)

    out = {}
    for spec in args.system:
        name, _, rest = spec.partition("=")
        out[name] = outputs(args, rest, setup, cases, tidy, clean)
    rule = out.get(RULE)

    def wrong(system: dict, c) -> int:
        return deletions(c.prompt, c.golden, system["repair"][c.id])[1]

    literal = [c for c in cases if "literal" in c.tags]
    repairs = [c for c in cases if "repair" in c.tags]
    negatives = [r for r in tidy if r["kind"] == "negative"]
    print(
        "| system | repair P | P excl. rule | repair R | repairs exact | literal damaged "
        "| excl. rule | tidy P | tidy R | tidy exact | tidy negatives damaged | clean changed "
        "| ms p50 / p95 |"
    )
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for name, got in out.items():
        rep = total([deletions(c.prompt, c.golden, got["repair"][c.id]) for c in cases])
        own = rep["wrong"] - (sum(wrong(rule, c) for c in cases) if rule else 0)
        own_p = rep["right"] / max(1, rep["right"] + max(0, own))
        damaged = [c for c in literal if not exact(got["repair"][c.id], c.golden)]
        rule_damaged = {c.id for c in literal if rule and not exact(rule["repair"][c.id], c.golden)}
        exacts = sum(exact(got["repair"][c.id], c.golden) for c in repairs)
        tid = total([deletions(r["input"], r["refs"][0], got["tidy"][r["id"]]) for r in tidy])
        tidy_exact = sum(any(exact(got["tidy"][r["id"]], f) for f in r["refs"]) for r in tidy)
        neg_damaged = sum(not exact(got["tidy"][r["id"]], r["input"]) for r in negatives)
        changed = sum(not exact(a, b) for a, b in zip(got["clean"], clean, strict=True))
        p95 = statistics.quantiles(got["ms"], n=20)[-1]
        print(
            f"| {name} | {rep['precision']:.2f} | {own_p:.2f} | {rep['recall']:.2f} "
            f"| {exacts}/{len(repairs)} | {len(damaged)}/{len(literal)} "
            f"| {len([c for c in damaged if c.id not in rule_damaged])}/{len(literal)} "
            f"| {tid['precision']:.2f} | {tid['recall']:.2f} | {tidy_exact}/{len(tidy)} "
            f"| {neg_damaged}/{len(negatives)} | {changed}/{len(clean)} "
            f"| {statistics.median(got['ms']):.1f} / {p95:.1f} |"
        )
    if args.verbose:
        for name, got in out.items():
            for c in cases:
                if any(deletions(c.prompt, c.golden, got["repair"][c.id])[1:]):
                    print(f"  {name} {c.id} [{','.join(c.tags)}] {c.prompt!r}")
                    print(f"      -> {got['repair'][c.id]!r}")
            for r in tidy:
                if not any(exact(got["tidy"][r["id"]], ref) for ref in r["refs"]):
                    print(f"  {name} {r['id']} [{r['kind']}/{r.get('class')}] {r['input']!r}")
                    print(f"      -> {got['tidy'][r['id']]!r}")
            for a, b in zip(got["clean"], clean, strict=True):
                if not exact(a, b):
                    print(f"  {name} clean {b!r}\n      -> {a!r}")
    if args.json:
        Path(args.json).write_text(json.dumps(out, indent=1))


if __name__ == "__main__":
    main()
